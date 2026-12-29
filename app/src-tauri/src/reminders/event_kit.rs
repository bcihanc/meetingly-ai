//! The Reminders app of a Mac, through EventKit (macOS 14 and newer, as for the calendar). It has a store and a thread of
//! its own, so a calendar that hangs does not hold it up.

use super::{List, Reminder, Reminders};
use crate::calendar::event_kit::{access, ask_permission, Desk};
use crate::calendar::ANSWERS_WITHIN;
use crate::calendar::Access;
use objc2::rc::Retained;
use objc2_event_kit::{EKCalendar, EKEntityType, EKEventStore, EKReminder};
use objc2_foundation::{NSError, NSString};

pub struct MacReminders {
    desk: Desk<Retained<EKEventStore>>,
}

impl Default for MacReminders {
    fn default() -> MacReminders {
        // Safety: making a store has no conditions, and asks nobody.
        MacReminders { desk: Desk::new("reminders", || unsafe { EKEventStore::new() }) }
    }
}

fn careful<A>(what: &str, run: impl FnOnce() -> A) -> Option<A> {
    crate::objc::careful("reminders", what, run)
}

/// The words of the error can name a list, so the log gets the number.
fn log_error(what: &str, error: &NSError) {
    crate::warn!("reminders", "{what}: error {}", error.code());
}

#[async_trait::async_trait]
impl Reminders for MacReminders {
    fn access(&self) -> Access {
        // Safety: it only looks at what was decided before.
        access(unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder) })
    }

    async fn connect(&self) -> bool {
        // Safety: see `ask_permission`.
        ask_permission(&self.desk, |store, told| unsafe { store.requestFullAccessToRemindersWithCompletion(told) }).await
    }

    async fn lists(&self) -> Option<Vec<List>> {
        self.desk.ask(ANSWERS_WITHIN, |store| {
            // Safety: nothing from before is kept, and the rest only reads, on the thread of the store.
            unsafe { store.reset() };
            let all = unsafe { store.calendarsForEntityType(EKEntityType::Reminder) };
            let list = |list: &EKCalendar| unsafe { List { id: list.calendarIdentifier().to_string(), title: list.title().to_string(), writable: list.allowsContentModifications() } };
            all.iter().filter_map(|one| careful("a list", || list(&one))).collect()
        }).await
    }

    async fn make_list(&self, title: &str) -> Option<String> {
        let title = title.to_string();
        self.desk.ask(ANSWERS_WITHIN, move |store| {
            // First where the user's new reminders go. An account of a company may take no list from an app, and then
            // another one does.
            // Safety: these only read, on the thread of the store.
            let accounts: Vec<Retained<NSString>> = unsafe {
                let first = store.defaultCalendarForNewReminders().and_then(|list| list.source());
                first.into_iter().chain(store.sources().iter()).map(|account| account.sourceIdentifier()).collect()
            };
            accounts.iter().find_map(|account| careful("a new list", || list_in(store, account, &title)).flatten())
        }).await.flatten()
    }

    async fn add(&self, list: &str, reminders: Vec<Reminder>) -> Option<bool> {
        let list = list.to_string();
        self.desk.ask(ANSWERS_WITHIN, move |store| {
            let added = careful("adding tasks", || add_to(store, &list, &reminders)) == Some(true);
            if !added {
                // Safety: nothing from before is kept. Else what was not written would go along with the next ones.
                unsafe { store.reset() };
            }
            added
        }).await
    }
}

/// The id of a new list in this account. None when it takes none.
fn list_in(store: &EKEventStore, account: &NSString, title: &str) -> Option<String> {
    // Safety: EventKit's own objects, on the thread of the store. A list that another account did not take goes with `reset`,
    // and nothing from before it is used after it.
    unsafe {
        store.reset();
        let account = store.sourceWithIdentifier(account)?;
        let list = EKCalendar::calendarForEntityType_eventStore(EKEntityType::Reminder, store);
        list.setTitle(&NSString::from_str(title));
        list.setSource(Some(&account));
        store.saveCalendar_commit_error(&list, true).inspect_err(|e| log_error("a new list", e)).ok()?;
        Some(list.calendarIdentifier().to_string())
    }
}

/// The store writes all of them in one step, or none.
fn add_to(store: &EKEventStore, list: &str, reminders: &[Reminder]) -> bool {
    // Safety: EventKit's own objects, on the thread of the store.
    unsafe {
        let Some(list) = store.calendarWithIdentifier(&NSString::from_str(list)) else {
            crate::warn!("reminders", "the list has gone");
            return false;
        };
        let save = |one: &Reminder| {
            let reminder = EKReminder::reminderWithEventStore(store);
            reminder.setTitle(Some(&NSString::from_str(&one.title)));
            reminder.setNotes(Some(&NSString::from_str(&one.note)));
            reminder.setCalendar(Some(&list));
            store.saveReminder_commit_error(&reminder, false)
        };
        reminders.iter().try_for_each(save).and_then(|_| store.commit()).inspect_err(|e| log_error("adding tasks", e)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_lets_the_app_ask() {
        // Without the text macOS ends an app that asks. There is no entitlement for the reminders alone.
        assert!(include_str!("../../Info.plist").contains("<key>NSRemindersFullAccessUsageDescription</key>"));
    }

    #[test]
    fn looking_at_the_permission_asks_nobody() {
        assert_ne!(MacReminders::default().access(), Access::Absent);
    }
}
