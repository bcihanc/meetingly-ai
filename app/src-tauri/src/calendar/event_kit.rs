//! The calendar of a Mac, through EventKit (macOS 14 and newer, where reading it has a permission of its own).
//!
//! The objects of EventKit belong to the thread that made them. So one thread has the store, and hands out plain values.
//! A calendar that hangs holds up that thread and nobody else.
//!
//! The store is set back before each reading, so it shows what the calendar holds at that moment, also when the
//! permission has just been given. So the app need not follow the notices about changes: it keeps nothing that could
//! become old.
//!
//! Only `connect` may ask the user. But macOS also asks by itself when an app that may only add events tries to read
//! some. So nothing here touches the store without the full permission.

use super::guests::{self, Invited};
use super::{links, Access, Answer, CalendarInfo, Diary, Event};
use block2::RcBlock;
use objc2::exception::{self, Exception};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::Bool;
use objc2::msg_send;
use objc2_core_graphics::{kCGColorSpaceSRGB, CGColor, CGColorRenderingIntent, CGColorSpace};
use objc2_event_kit::{EKAuthorizationStatus, EKCalendar, EKEntityType, EKEvent, EKEventStatus, EKEventStore, EKParticipant, EKParticipantStatus, EKParticipantType};
use objc2_foundation::{NSArray, NSDate, NSError, NSException, NSOperatingSystemVersion, NSProcessInfo, NSString, NSURL};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::timeout;

/// A reading takes far less when all is well. But a late answer is no use to the next question, which reads again, so a
/// slow calendar gets its time. Whoever cannot wait so long puts a limit of their own around the question.
const ANSWERS_WITHIN: Duration = Duration::from_secs(10);
/// For the user, who may be away while macOS asks.
const USER_ANSWERS_WITHIN: Duration = Duration::from_secs(300);
/// So much earlier than asked for. Apple does not say whether an event that began before the time is among those that
/// EventKit finds for it, and there are reports that it is not.
const EARLIER: f64 = 24.0 * 3_600_000.0;

pub fn is_possible() -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion { majorVersion: 14, minorVersion: 0, patchVersion: 0 })
}

/// What `read` gives. None when it fails: EventKit throws exceptions of Objective-C, which would end the whole app, and
/// the bindings panic over a nil that Apple's headers rule out. So it stands around everything that can fail alone.
fn careful<A>(what: &str, read: impl FnOnce() -> A) -> Option<A> {
    match catch_unwind(AssertUnwindSafe(|| exception::catch(AssertUnwindSafe(read)))) {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(exception)) => {
            crate::warn!("calendar", "{what} failed: {}", kind(exception.as_deref()));
            None
        }
        // A panic writes its own line.
        Err(_) => None,
    }
}

/// The name of an exception. Its reason can quote what is in the calendar, so the log does not get that.
fn kind(exception: Option<&Exception>) -> String {
    exception.and_then(|e| e.downcast_ref::<NSException>()).map_or_else(|| "unknown exception".into(), |e| e.name().to_string())
}

type Question<T> = Box<dyn FnOnce(&T) + Send>;

/// Something that belongs to one thread, and that thread. Both begin with the first question.
struct Desk<T> {
    questions: OnceLock<mpsc::Sender<Question<T>>>,
    make: fn() -> T,
}

impl<T: 'static> Desk<T> {
    fn new(make: fn() -> T) -> Desk<T> {
        Desk { questions: OnceLock::new(), make }
    }

    /// None when the answer does not come in time.
    async fn ask<A: Send + 'static>(&self, within: Duration, question: impl FnOnce(&T) -> A + Send + 'static) -> Option<A> {
        let (answer, answered) = oneshot::channel();
        let asked: Question<T> = Box::new(move |thing| {
            // After it has hung, the questions that nobody waits for any more are left out.
            if !answer.is_closed() {
                let _ = answer.send(question(thing));
            }
        });
        let _ = self.questions.get_or_init(|| self.begin()).send(asked);
        match timeout(within, answered).await {
            // Without an answer the question has failed, and `careful` has said why.
            Ok(answer) => answer.ok(),
            Err(_) => {
                crate::warn!("calendar", "no answer within {} s", within.as_secs());
                None
            }
        }
    }

    fn begin(&self) -> mpsc::Sender<Question<T>> {
        let (send, questions) = mpsc::channel::<Question<T>>();
        let make = self.make;
        let work = move || {
            let mut thing = None;
            for question in questions {
                // The pool frees what EventKit handed out for this question.
                autoreleasepool(|_| {
                    if thing.is_none() {
                        thing = careful("opening it", make);
                    }
                    if let Some(thing) = &thing {
                        careful("a question", || question(thing));
                    }
                });
            }
        };
        if let Err(e) = std::thread::Builder::new().name("calendar".into()).spawn(work) {
            crate::warn!("calendar", "no thread for it: {e}");
        }
        send
    }
}

pub struct MacDiary {
    desk: Desk<Retained<EKEventStore>>,
}

impl Default for MacDiary {
    fn default() -> MacDiary {
        // Safety: making a store has no conditions, and asks nobody.
        MacDiary { desk: Desk::new(|| unsafe { EKEventStore::new() }) }
    }
}

#[async_trait::async_trait]
impl Diary for MacDiary {
    fn access(&self) -> Access {
        // Safety: it only looks at what was decided before.
        access(unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) })
    }

    async fn connect(&self) -> Result<(), String> {
        let (answer, answered) = oneshot::channel();
        let asked = self.desk.ask(USER_ANSWERS_WITHIN, move |store| {
            let answer = Mutex::new(Some(answer));
            let told = RcBlock::new(move |_granted: Bool, error: *mut NSError| {
                // Safety: it is an error or nil, and stays until this returns.
                if let Some(error) = unsafe { error.as_ref() } {
                    crate::warn!("calendar", "the permission: error {}", error.code());
                }
                if let Some(answer) = answer.lock().unwrap().take() {
                    let _ = answer.send(());
                }
            });
            // Safety: EventKit makes its own copy of the block, which may be called on any thread. The store stays.
            unsafe { store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&told)) }
        });
        asked.await.ok_or_else(super::no_answer)?;
        timeout(USER_ANSWERS_WITHIN, answered).await.ok().and_then(Result::ok).ok_or_else(super::no_answer)
    }

    async fn calendars(&self) -> Option<Vec<CalendarInfo>> {
        if self.access() != Access::Connected {
            return Some(vec![]);
        }
        self.desk.ask(ANSWERS_WITHIN, |store| {
            // Safety: nothing from before is kept.
            unsafe { store.reset() };
            let all = unsafe { store.calendarsForEntityType(EKEntityType::Event) };
            all.iter().filter_map(|calendar| careful("a calendar", || calendar_info(&calendar))).collect()
        }).await
    }

    async fn events(&self, from: f64, to: f64) -> Option<Vec<Event>> {
        if self.access() != Access::Connected {
            return Some(vec![]);
        }
        self.desk.ask(ANSWERS_WITHIN, move |store| {
            let date = |ms: f64| NSDate::dateWithTimeIntervalSince1970(ms / 1000.0);
            // Safety: nothing from before is kept, and the predicate is one that this store has made. The array can be nil.
            let found: Option<Retained<NSArray<EKEvent>>> = unsafe {
                store.reset();
                let time = store.predicateForEventsWithStartDate_endDate_calendars(&date(from - EARLIER), &date(to), None);
                msg_send![&**store, eventsMatchingPredicate: &*time]
            };
            let events = found.iter().flat_map(|all| all.iter()).filter_map(|one| careful("an event", || event(&one)).flatten());
            events.filter(|e| e.start <= to && e.end >= from).collect()
        }).await
    }
}

fn access(status: EKAuthorizationStatus) -> Access {
    match status {
        EKAuthorizationStatus::NotDetermined => Access::NotAsked,
        EKAuthorizationStatus::FullAccess => Access::Connected,
        EKAuthorizationStatus::Restricted => Access::Restricted,
        // Denied, and permission to add events only, which the user can choose in System Settings.
        _ => Access::Refused,
    }
}

fn text(string: Option<Retained<NSString>>) -> String {
    string.map(|s| s.to_string()).unwrap_or_default()
}

fn calendar_info(calendar: &EKCalendar) -> CalendarInfo {
    // Safety: these only read, on the thread of the store.
    unsafe {
        CalendarInfo {
            id: calendar.calendarIdentifier().to_string(),
            title: calendar.title().to_string(),
            account: text(calendar.source().map(|account| account.title())),
            color: calendar.CGColor().and_then(|color| hex(&color)),
        }
    }
}

/// None when it has no time, which only one that was never saved can lack.
fn event(event: &EKEvent) -> Option<Event> {
    // Safety: these only read, on the thread of the store. Where the headers do not promise a value, or promise one that is
    // known to be missing at times, it is asked for as an option: the bindings would give up over a nil.
    unsafe {
        let (start, end, title): (Option<Retained<NSDate>>, Option<Retained<NSDate>>, Option<Retained<NSString>>) = (msg_send![event, startDate], msg_send![event, endDate], msg_send![event, title]);
        let (start, end) = (ms(&*start?), ms(&*end?));
        let link = event.URL().and_then(|url| url.absoluteString());
        let texts = [link, event.location(), event.notes()].map(text);
        // An event whose guests cannot be read still has a title and a time.
        let attendees = careful("the guests", || event.attendees()).flatten();
        let invited: Vec<Invited> = attendees.iter().flat_map(|all| all.iter()).filter_map(|one| careful("a guest", || person(&one))).collect();
        let organizer = careful("the organizer", || event.organizer().map(|one| person(&one))).flatten();
        Some(Event {
            // All dates of a repeated event share one identifier.
            id: format!("{}@{start}", text(event.eventIdentifier())),
            title: text(title).split_whitespace().collect::<Vec<_>>().join(" "),
            start,
            end,
            all_day: event.isAllDay(),
            cancelled: event.status() == EKEventStatus::Canceled,
            answer: guests::answer(&invited),
            guests: guests::guests(organizer, invited),
            link: links::call_link(texts.iter().map(String::as_str)),
            calendar: event.calendar().map(|calendar| calendar.calendarIdentifier().to_string()).unwrap_or_default(),
        })
    }
}

fn ms(date: &NSDate) -> f64 {
    (date.timeIntervalSince1970() * 1000.0).round()
}

fn person(one: &EKParticipant) -> Invited {
    // Safety: as in `event`. The URL is nil for addresses that make none, as some of Microsoft 365.
    unsafe {
        let url: Option<Retained<NSURL>> = msg_send![one, URL];
        let kind = one.participantType();
        Invited {
            name: one.name().map(|name| name.to_string()),
            url: url.and_then(|url| url.absoluteString()).map(|url| url.to_string()),
            is_person: kind != EKParticipantType::Room && kind != EKParticipantType::Resource,
            is_user: one.isCurrentUser(),
            answer: answer(one.participantStatus()),
        }
    }
}

fn answer(status: EKParticipantStatus) -> Answer {
    match status {
        EKParticipantStatus::Pending => Answer::Pending,
        EKParticipantStatus::Accepted => Answer::Accepted,
        EKParticipantStatus::Tentative => Answer::Tentative,
        // With the second one somebody else goes in the user's place.
        EKParticipantStatus::Declined | EKParticipantStatus::Delegated => Answer::Declined,
        _ => Answer::None,
    }
}

/// "#rrggbb", whatever colours the calendar counts in.
fn hex(color: &CGColor) -> Option<String> {
    // Safety: without options there is nothing that could have the wrong type.
    let color = unsafe {
        let srgb = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
        CGColor::new_copy_by_matching_to_color_space(Some(&srgb), CGColorRenderingIntent::RenderingIntentDefault, Some(color), None)?
    };
    let (parts, count) = (CGColor::components(Some(&color)), CGColor::number_of_components(Some(&color)));
    if parts.is_null() || count != 4 {
        return None;
    }
    // Safety: it has as many numbers as it says, red, green and blue first, and they stay as long as the colour.
    let parts = unsafe { std::slice::from_raw_parts(parts, 3) };
    Some(parts.iter().fold("#".into(), |hex, part| format!("{hex}{:02x}", (part.clamp(0.0, 1.0) * 255.0).round() as u8)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    use std::time::Instant;

    #[test]
    fn only_the_full_permission_counts() {
        assert_eq!(access(EKAuthorizationStatus::FullAccess), Access::Connected);
        assert_eq!(access(EKAuthorizationStatus::WriteOnly), Access::Refused);
        assert_eq!(access(EKAuthorizationStatus::Denied), Access::Refused);
        assert_eq!(access(EKAuthorizationStatus::Restricted), Access::Restricted);
        assert_eq!(access(EKAuthorizationStatus::NotDetermined), Access::NotAsked);
        assert_eq!(access(EKAuthorizationStatus(99)), Access::Refused, "one that a later macOS adds");
    }

    #[tokio::test]
    async fn looking_at_the_permission_begins_nothing() {
        let diary = MacDiary::default();
        assert_ne!(diary.access(), Access::Absent);
        assert!(diary.desk.questions.get().is_none(), "no store is made for it");
    }

    #[test]
    fn an_invitation_handed_on_is_declined() {
        assert_eq!(answer(EKParticipantStatus::Delegated), Answer::Declined);
        assert_eq!(answer(EKParticipantStatus::Unknown), Answer::None);
    }

    #[test]
    fn a_colour_is_told_in_hex() {
        assert_eq!(hex(&CGColor::new_srgb(1.0, 0.5, 0.0, 1.0)).as_deref(), Some("#ff8000"));
        assert_eq!(hex(&CGColor::new_generic_gray_gamma2_2(1.0, 1.0)).as_deref(), Some("#ffffff"), "one of a single number");
    }

    const SOON: Duration = Duration::from_millis(100);
    /// For an answer that does come, also while the computer is busy.
    const LONG: Duration = Duration::from_secs(60);

    /// `Cell` cannot be shared between threads, like a store.
    fn desk() -> Desk<Cell<u32>> {
        Desk::new(|| Cell::new(0))
    }

    #[tokio::test]
    async fn one_thread_answers_all_questions() {
        let desk = desk();
        let next = |n: &Cell<u32>| (n.replace(n.get() + 1), std::thread::current().id());
        let (first, second) = (desk.ask(LONG, next).await.unwrap(), desk.ask(LONG, next).await.unwrap());
        assert_eq!((first.0, second.0, first.1 == second.1), (0, 1, true));
        assert_ne!(first.1, std::thread::current().id());
    }

    #[tokio::test]
    async fn a_calendar_that_hangs_holds_nobody_up() {
        let desk = desk();
        let (go_on, hangs) = mpsc::channel::<()>();
        let began = Instant::now();
        assert_eq!(desk.ask(SOON, move |_| hangs.recv().is_ok()).await, None);
        assert_eq!(desk.ask(SOON, |n| n.set(100)).await, None, "it waits behind the first");
        assert!(began.elapsed() < LONG);
        go_on.send(()).unwrap();
        assert_eq!(desk.ask(LONG, |n| n.get()).await, Some(0), "it answers again, and the question given up was left out");
    }

    /// EventKit reports some faults like this. It is no panic, and Rust alone cannot catch it. Its reason says what was
    /// asked for.
    fn objective_c_exception() -> u32 {
        let _ = NSArray::<NSString>::new().objectAtIndex(7);
        0
    }

    #[test]
    fn what_cannot_be_read_costs_only_itself() {
        let read = |n: u32| careful("a number", || if n == 2 { objective_c_exception() } else { n });
        assert_eq!([1, 2, 3].into_iter().filter_map(read).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(careful("a list", || careful("a part of it", objective_c_exception)), Some(None));
    }

    #[test]
    fn an_exception_is_told_by_its_name_alone() {
        let exception = exception::catch(objective_c_exception).unwrap_err().unwrap();
        assert!(exception.to_string().contains("index 7"), "its reason is about the content: {exception}");
        assert_eq!(kind(Some(&exception)), "NSRangeException");
        assert_eq!(kind(None), "unknown exception");
    }

    #[tokio::test]
    async fn what_could_not_be_opened_is_opened_with_the_next_question() {
        static TRIES: AtomicU32 = AtomicU32::new(0);
        let desk = Desk::new(|| if TRIES.fetch_add(1, SeqCst) == 0 { objective_c_exception() } else { 5 });
        assert_eq!(desk.ask(LONG, |n| *n).await, None);
        assert_eq!((desk.ask(LONG, |n| *n).await, desk.ask(LONG, |n| *n).await), (Some(5), Some(5)));
        assert_eq!(TRIES.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn a_question_that_fails_costs_only_its_own_answer() {
        let desk = desk();
        assert_eq!(desk.ask(LONG, |_| objective_c_exception()).await, None);
        assert_eq!(desk.ask(LONG, |_| -> u32 { panic!("a nil where none should be") }).await, None);
        assert_eq!(desk.ask(LONG, |n| n.get()).await, Some(0));
    }
}
