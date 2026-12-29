//! The tasks of a report in the Reminders app of the Mac. They go into a list of their own, "Meetingly", when the user
//! presses the button, and macOS asks for the permission then and not before. Nothing is read there but the names of the
//! lists.
//!
//! `Reminders` is that app as the rest of ours sees it, so that nothing but reminders/event_kit.rs needs a real one.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod event_kit;

use crate::calendar::Access;
use crate::i18n::t;
use crate::owners::{as_read, with_voices, without_labels};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

/// The list that the tasks go into. It is found by its name, so one that the user has made is as good.
const LIST: &str = "Meetingly";

#[derive(Clone, Debug, PartialEq)]
pub struct List {
    pub id: String,
    pub title: String,
    /// Not so when somebody else shares it and lets the user only read it.
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reminder {
    pub title: String,
    pub note: String,
}

/// None is an answer that did not come, as with `Diary`.
#[async_trait::async_trait]
pub trait Reminders: Send + Sync {
    /// Asks the user nothing.
    fn access(&self) -> Access;
    /// The only call that makes macOS ask the user. False when nobody has answered. What they have said is in `access`.
    async fn connect(&self) -> bool;
    async fn lists(&self) -> Option<Vec<List>>;
    /// Its id. None when it could not be made.
    async fn make_list(&self, title: &str) -> Option<String>;
    /// All of them, or false and none.
    async fn add(&self, list: &str, reminders: Vec<Reminder>) -> Option<bool>;
}

/// The reminders of this computer.
pub fn of_this_computer() -> Arc<dyn Reminders> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if crate::calendar::is_possible() {
        return Arc::new(event_kit::MacReminders::default());
    }
    Arc::new(NoReminders)
}

/// Where the app can add none. The page has no button for them then.
pub struct NoReminders;

#[async_trait::async_trait]
impl Reminders for NoReminders {
    fn access(&self) -> Access {
        Access::Absent
    }

    async fn connect(&self) -> bool {
        true
    }

    async fn lists(&self) -> Option<Vec<List>> {
        Some(vec![])
    }

    async fn make_list(&self, _title: &str) -> Option<String> {
        None
    }

    async fn add(&self, _list: &str, _reminders: Vec<Reminder>) -> Option<bool> {
        Some(false)
    }
}

/// A task as it stands in the reminders. All tasks there are the user's own, so one of theirs does not say so.
pub fn title(task: &str, owner: Option<&str>, voices: &BTreeSet<i64>) -> String {
    if owner == Some("You") { with_voices(&without_labels(task, owner), voices).into() } else { as_read(task, owner, voices).into() }
}

fn tasks(report: &Value) -> Vec<&str> {
    report["actionItems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// Which tasks of a new report are in the reminders already: those with the same text as one that is. `added` has their
/// places in the old report.
pub fn follow(old: Option<&Value>, added: &[usize], new: &Value) -> Vec<usize> {
    let old = old.map(tasks).unwrap_or_default();
    // Of two with the same text each one counts for itself.
    let mut left: Vec<&str> = added.iter().filter_map(|&i| old.get(i).copied()).collect();
    let mut is_added = |task: &str| left.iter().position(|text| *text == task).map(|at| left.swap_remove(at)).is_some();
    tasks(new).into_iter().enumerate().filter_map(|(i, task)| is_added(task).then_some(i)).collect()
}

/// Puts them into the list, and asks for the permission first when nobody has yet. An error is in words for the user.
pub async fn add(app: &dyn Reminders, reminders: Vec<Reminder>) -> Result<(), String> {
    if app.access() == Access::NotAsked {
        let answered = app.connect().await;
        crate::info!("reminders", "asked for the permission: {:?}", app.access());
        if !answered || app.access() == Access::NotAsked {
            return Err(t("macOS gave no answer. Quit Meetingly, open it again and add the tasks once more."));
        }
    }
    let failed = || t("The tasks could not be added to the Reminders app.");
    match app.access() {
        Access::Connected => {}
        Access::Restricted => return Err(t("This Mac does not let Meetingly use the reminders. Only its administrator can change that.")),
        Access::Refused => return Err(t("Meetingly is not allowed to use your reminders. Allow it in System Settings → Privacy & Security → Reminders, then quit Meetingly and open it again.")),
        Access::NotAsked | Access::Absent => return Err(failed()),
    }
    let no_answer = || t("The Reminders app does not answer. Look there before you add the tasks again.");
    let lists = app.lists().await.ok_or_else(no_answer)?;
    let list = match lists.into_iter().filter(|list| list.title == LIST && list.writable).min_by(|a, b| a.id.cmp(&b.id)) {
        Some(list) => list.id,
        None => app.make_list(LIST).await.ok_or_else(|| t("The list “Meetingly” could not be made in the Reminders app."))?,
    };
    let count = reminders.len();
    if !app.add(&list, reminders).await.ok_or_else(no_answer)? {
        return Err(failed());
    }
    crate::info!("reminders", "{count} task(s) added");
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::i18n::in_language;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::Mutex;
    use std::time::Duration;

    /// Reminders that are made up. They count how often the user was asked.
    pub struct MadeUp {
        pub access: Mutex<Access>,
        /// What the user answers when macOS asks. None: nothing.
        pub says: Option<Access>,
        pub asked: AtomicUsize,
        pub lists: Mutex<Vec<List>>,
        /// The list and the reminder.
        pub added: Mutex<Vec<(String, Reminder)>>,
        pub fails: Mutex<bool>,
    }

    impl MadeUp {
        pub fn with(access: Access) -> MadeUp {
            MadeUp { access: Mutex::new(access), says: Some(Access::Connected), asked: Default::default(), lists: Mutex::new(vec![list("1", "Alışveriş", true)]), added: Default::default(), fails: Default::default() }
        }

        pub fn titles(&self) -> Vec<String> {
            self.added.lock().unwrap().iter().map(|(_, one)| one.title.clone()).collect()
        }
    }

    fn list(id: &str, title: &str, writable: bool) -> List {
        List { id: id.into(), title: title.into(), writable }
    }

    #[async_trait::async_trait]
    impl Reminders for MadeUp {
        fn access(&self) -> Access {
            *self.access.lock().unwrap()
        }

        async fn connect(&self) -> bool {
            self.asked.fetch_add(1, SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            let Some(says) = self.says else { return false };
            *self.access.lock().unwrap() = says;
            true
        }

        async fn lists(&self) -> Option<Vec<List>> {
            assert_eq!(self.access(), Access::Connected, "nothing is read without the permission");
            Some(self.lists.lock().unwrap().clone())
        }

        async fn make_list(&self, title: &str) -> Option<String> {
            let mut lists = self.lists.lock().unwrap();
            let id = format!("new {}", lists.len());
            lists.push(list(&id, title, true));
            Some(id)
        }

        async fn add(&self, list: &str, reminders: Vec<Reminder>) -> Option<bool> {
            if *self.fails.lock().unwrap() {
                return Some(false);
            }
            self.added.lock().unwrap().extend(reminders.into_iter().map(|one| (list.into(), one)));
            Some(true)
        }
    }

    fn task(title: &str) -> Vec<Reminder> {
        vec![Reminder { title: title.into(), note: "Haftalık toplantı".into() }]
    }

    #[tokio::test]
    async fn the_list_is_made_once_and_the_user_is_asked_once() {
        let app = MadeUp::with(Access::NotAsked);
        for title in ["teklifi gönder", "ofisi ara"] {
            add(&app, task(title)).await.unwrap();
        }
        assert_eq!((app.asked.load(SeqCst), app.lists.lock().unwrap().len()), (1, 2));
        assert_eq!(*app.added.lock().unwrap(), [("new 1".into(), task("teklifi gönder").remove(0)), ("new 1".into(), task("ofisi ara").remove(0))]);
    }

    #[tokio::test]
    async fn a_list_of_that_name_is_used_unless_the_user_may_only_read_it() {
        let app = MadeUp::with(Access::Connected);
        *app.lists.lock().unwrap() = vec![list("3", "Meetingly", true), list("1", "Meetingly", false), list("2", "Meetingly", true)];
        add(&app, task("a")).await.unwrap();
        *app.lists.lock().unwrap() = vec![list("1", "Meetingly", false), list("2", "meetingly notları", true)];
        add(&app, task("b")).await.unwrap();
        assert_eq!(app.added.lock().unwrap().iter().map(|(list, _)| list.as_str()).collect::<Vec<_>>(), ["2", "new 2"]);
    }

    #[tokio::test]
    async fn a_refusal_says_where_to_allow_it() {
        for (app, says) in [
            (MadeUp::with(Access::Refused), "System Settings → Privacy & Security → Reminders"),
            (MadeUp { says: Some(Access::Refused), ..MadeUp::with(Access::NotAsked) }, "System Settings → Privacy & Security → Reminders"),
            (MadeUp { says: None, ..MadeUp::with(Access::NotAsked) }, "macOS gave no answer"),
            (MadeUp::with(Access::Restricted), "administrator"),
        ] {
            let error = add(&app, task("teklifi gönder")).await.unwrap_err();
            assert!(error.contains(says), "{error}");
            assert!(app.added.lock().unwrap().is_empty() && app.lists.lock().unwrap().len() == 1, "nothing is made either");
        }
    }

    #[tokio::test]
    async fn what_could_not_be_added_is_told() {
        let app = MadeUp::with(Access::Connected);
        *app.fails.lock().unwrap() = true;
        assert_eq!(add(&app, task("a")).await.unwrap_err(), "The tasks could not be added to the Reminders app.");
        assert!(add(&NoReminders, task("a")).await.is_err());
    }

    #[test]
    fn a_task_of_the_user_does_not_say_whose_it_is() {
        in_language("tr", || {
            for (task, owner, there) in [
                ("You: teklifi gönder", Some("You"), "teklifi gönder"),
                ("You: senaryoları Speaker 2’ye gönder", Some("You"), "senaryoları Konuşmacı 2’ye gönder"),
                ("You ve Ayşe: sunumu hazırla", Some("You, Ayşe Yılmaz"), "Siz ve Ayşe: sunumu hazırla"),
                ("Speaker 2: salonu ayırtır", Some("Speaker 2"), "Konuşmacı 2: salonu ayırtır"),
                ("Ayşe: sözleşmeyi hazırlar", Some("Ayşe Yılmaz"), "Ayşe: sözleşmeyi hazırlar"),
                ("Bütçe: kontrol edilecek", None, "Bütçe: kontrol edilecek"),
            ] {
                assert_eq!(title(task, owner, &BTreeSet::from([2])), there);
            }
        });
    }

    #[test]
    fn the_marks_follow_the_same_texts() {
        let old = json!({ "actionItems": ["You: a", "Ayşe: b", "c", "c"] });
        let follow = |added: &[usize], new: Value| follow(Some(&old), added, &json!({ "actionItems": new }));
        assert_eq!(follow(&[0, 1], json!(["x", "Ayşe: b", "You: a"])), [1, 2]);
        assert_eq!(follow(&[0, 1], json!(["You: A", "Mehmet: b"])), [0; 0], "another text is another task");
        assert_eq!(follow(&[2], json!(["c", "c"])), [0], "only one of them is there");
        assert_eq!(follow(&[2, 3], json!(["c", "x", "c"])), [0, 2]);
        assert_eq!(follow(&[9], json!(["c"])), [0; 0]);
        assert_eq!(follow(&[0], Value::Null), [0; 0]);
        assert_eq!(super::follow(None, &[0], &old), [0; 0]);
    }
}
