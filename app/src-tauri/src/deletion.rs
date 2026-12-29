//! Deletes a stored meeting for good: its text file, its recordings, the copy for the next start, and its record in the
//! archive. The record goes last. So a kill in the middle leaves a meeting in the list that has less to it and can be
//! deleted once more, and never something that nobody can reach.
//!
//! With the record goes what the memory still has of the meeting: the questions about it, and its words for new requests.
//! A report that is being written has them too, and so has whoever finds out who spoke, so the meeting waits for them.

use crate::app::session_started;
use crate::chat::ChatService;
use crate::disk;
use crate::i18n::{t, tv};
use crate::meeting_questions::MeetingQuestions;
use crate::meetings::{Meeting, MeetingStore};
use crate::people::{still_finding, People};
use crate::practice::PracticeService;
use crate::recordings::{Recordings, What};
use crate::reports::ReportGenerator;
use crate::session::RecordingSession;
use crate::suggestions::SuggestionService;
use crate::transcript_files::TranscriptAutosave;
use crate::unfinished::Unfinished;
use std::sync::Arc;

/// Everybody who has something of a meeting.
pub struct Deletion<'a> {
    pub meetings: &'a Arc<MeetingStore>,
    pub autosave: &'a Arc<TranscriptAutosave>,
    pub recordings: &'a Recordings,
    pub unfinished: &'a Unfinished,
    pub reports: &'a ReportGenerator,
    pub people: &'a People,
    pub practice: &'a PracticeService,
    pub questions: &'a MeetingQuestions,
    pub session: &'a RecordingSession,
    pub chat: &'a ChatService,
    pub suggestions: &'a SuggestionService,
    /// Whether the account has it too (cloud.rs), and would bring it back.
    pub in_account: &'a (dyn Fn(&Meeting) -> bool + Sync),
}

impl Deletion<'_> {
    /// A line for the user when something stays. An error, also in words for the user, when the meeting stays.
    pub async fn delete(&self, id: &str) -> Result<Option<String>, String> {
        if self.session.draft().or_else(|| self.practice.draft()).is_some_and(|m| m.id == id) {
            return Err(t("This meeting is still going on. It can be deleted when it is over."));
        }
        // Held to the end, so that nobody looks for its people and no report begins meanwhile.
        let Some(_people) = self.people.claim(id) else { return Err(still_finding()) };
        let nobody_writes = (self.reports.claim(id), self.practice.claim(id));
        let (Some(_report), Some(_feedback)) = nobody_writes else {
            return Err(t("Meetingly is still writing the report or the feedback. Delete it when that is done."));
        };
        let m = self.meetings.get(id).ok_or_else(|| t("This meeting could not be found."))?;
        if (self.in_account)(&m) {
            return Err(t("This meeting is in your account too, and would come back from there. Delete it in the web dashboard, and it goes here as well."));
        }

        // An id that no folder can have is refused here, before anything of the meeting is gone.
        self.recordings.folder(id)?;

        // Apart, because it can wait for the user's answer to macOS.
        let (autosave, meetings, start) = (self.autosave.clone(), self.meetings.clone(), m.start_time);
        let text_file = tauri::async_runtime::spawn_blocking(move || autosave.delete_of(&m, &meetings)).await.map_err(|e| e.to_string())??;
        self.recordings.delete(id, What::All).await?;
        self.unfinished.forget(id).map_err(|e| {
            crate::warn!("session", "the copy of a meeting could not be deleted: {e}");
            format!("{} {}", t("The meeting could not be deleted."), disk::why(&e))
        })?;
        self.meetings.delete(id);
        crate::info!("meetings", "a meeting is deleted");

        self.questions.forget(id);
        if self.session.forget(id) {
            session_started(self.chat, self.suggestions);
        }
        let damaged = self.meetings.damaged_with(start);
        let copy = (!damaged.is_empty()).then(|| tv("A damaged list of meetings in the app's own folder can still have its words: {file}", &[("file", damaged.join(", "))]));
        let stays: Vec<String> = [text_file, copy].into_iter().flatten().collect();
        Ok((!stays.is_empty()).then(|| format!("{} {}", t("It is deleted."), stays.join("\n"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::{Segment, TextFile};
    use crate::privacy_tests::{new_folder, world_in, World};
    use crate::session::tests::{keep_local, until};
    use crate::settings::Origin;
    use crate::test_server::{Reply, TestServer};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    impl World {
        pub(crate) fn deletion(&self) -> Deletion<'_> {
            Deletion {
                meetings: &self.meetings,
                autosave: &self.autosave,
                recordings: &self.recordings,
                unfinished: &self.unfinished,
                reports: &self.reports,
                people: &self.people,
                practice: &self.practice,
                questions: &self.questions,
                session: &self.session,
                chat: &self.chat,
                suggestions: &self.suggestions,
                in_account: &|_| false,
            }
        }

        pub(crate) async fn delete(&self, id: &str) -> Result<Option<String>, String> {
            self.deletion().delete(id).await
        }

        /// A meeting with a second of sound in which this was said, until its report has ended and nobody looks for its people.
        async fn meeting(&self, words: &str) -> Meeting {
            self.session.start().await.unwrap();
            self.session.send_audio(&[1; 64_000]);
            self.hear(words);
            self.autosave.save();
            self.unfinished.save().unwrap();
            let id = self.session.finish().await.unwrap().id;
            until("the end of the report", || !self.reports.is_running(&id)).await;
            until("the people", || !self.people.is_finding(&id)).await;
            self.recordings.written().await;
            self.meetings.get(&id).unwrap()
        }
    }

    /// The folders and files of a run in which these words are, by their name or content.
    fn with_words(dir: &Path, words: &str) -> Vec<PathBuf> {
        let mut found = vec![];
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().contains(words) || std::fs::read(&path).is_ok_and(|content| String::from_utf8_lossy(&content).contains(words)) {
                found.push(path.clone());
            }
            found.extend(with_words(&path, words));
        }
        found
    }

    #[tokio::test]
    async fn a_meeting_goes_with_everything_that_was_kept_of_it() {
        for private in [false, true] {
            let dir = new_folder();
            let w = world_in(&dir);
            keep_local(&w.session, private);
            let other = w.meeting("The weather is nice today, and it stays like that.").await;
            let m = w.meeting("CHESTNUT is the name that we have agreed on for it.").await;
            assert!(m.text_file.is_some() && w.recordings.of(&m.id).is_some(), "the archive knows its text file");
            assert_eq!(with_words(&dir, "CHESTNUT").len(), 3, "in the archive, its text file, and the copy for the next start");

            assert_eq!(w.delete(&m.id).await, Ok(None));
            assert_eq!((w.meetings.get(&m.id), w.recordings.of(&m.id)), (None, None));
            assert_eq!((with_words(&dir, "CHESTNUT"), with_words(&dir, &m.id)), (vec![], vec![]));
            assert_eq!((w.meetings.list().len(), with_words(&dir, "weather").len(), w.recordings.of(&other.id).is_some()), (1, 3, true), "the other one is whole");
            assert_eq!(w.delete(&m.id).await, Err("This meeting could not be found.".into()));

            // The next start finds nothing either.
            let next = world_in(&dir);
            next.unfinished.recover(&next.meetings, false);
            next.recordings.tidy(&next.meetings, &next.unfinished).await;
            assert_eq!(next.meetings.list().into_iter().map(|m| m.id).collect::<Vec<_>>(), [other.id]);
            assert!(!crate::logger::lines().iter().any(|line| line.contains("CHESTNUT")));
        }
    }

    #[tokio::test]
    async fn a_text_file_that_was_edited_stays_and_the_answer_says_so() {
        let dir = new_folder();
        let w = world_in(&dir);
        let m = w.meeting("The price is forty, and we have until May to say yes.").await;
        let file = PathBuf::from(&m.text_file.as_ref().unwrap().path);
        std::fs::write(&file, "My own notes").unwrap();
        let line = w.delete(&m.id).await.unwrap().unwrap();
        assert!(line.contains(&*file.file_name().unwrap().to_string_lossy()), "{line}");
        assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), w.meetings.get(&m.id)), ("My own notes", None));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_cannot_be_deleted_keeps_its_meeting_so_that_it_can_be_tried_again() {
        let dir = new_folder();
        let w = world_in(&dir);
        let m = w.meeting("The price is forty, and we have until May to say yes.").await;
        // In the order in which they go: the text file, the recording, the copy.
        let text = PathBuf::from(&m.text_file.as_ref().unwrap().path);
        let rights = |path: &Path, mode| std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        for (stuck, what) in [(text.parent().unwrap().to_path_buf(), "text file"), (dir.join("recordings"), "recording")] {
            rights(&stuck, 0o500);
            let refused = w.delete(&m.id).await.unwrap_err();
            rights(&stuck, 0o700);
            assert!(refused.contains(what) && refused.contains("The system refused access."), "{refused}");
            assert!(w.meetings.get(&m.id).is_some());
        }
        let copy = dir.join(format!("unfinished-{}.json", m.id));
        std::fs::remove_file(&copy).unwrap();
        std::fs::create_dir(&copy).unwrap(); // a folder is not deleted like a file
        assert!(w.delete(&m.id).await.unwrap_err().starts_with("The meeting could not be deleted."));
        assert!(w.meetings.get(&m.id).is_some());
        std::fs::remove_dir(&copy).unwrap();
        assert_eq!((w.delete(&m.id).await, w.meetings.get(&m.id)), (Ok(None), None));
    }

    #[tokio::test]
    async fn a_kill_in_the_middle_leaves_a_meeting_that_can_be_deleted_again() {
        let dir = new_folder();
        let w = world_in(&dir);
        let m = w.meeting("The price is forty, and we have until May to say yes.").await;
        // The archive cannot be written, so the disk still has the record when the app is killed. All before it is gone.
        std::fs::create_dir_all(dir.join("meetings.json.tmp/x")).unwrap();
        assert_eq!(w.delete(&m.id).await, Ok(None));
        std::fs::remove_dir_all(dir.join("meetings.json.tmp")).unwrap();
        let next = world_in(&dir);
        assert!(next.meetings.get(&m.id).is_some(), "it is in the list, where the user can reach it");
        // The new run does not know who has deleted the text file, and says so.
        assert!(next.delete(&m.id).await.unwrap().unwrap().contains("not where Meetingly wrote it"));
        assert_eq!((next.meetings.get(&m.id), world_in(&dir).meetings.list().len()), (None, 0));
    }

    #[tokio::test]
    async fn neither_a_running_meeting_nor_one_that_is_written_about_can_be_deleted() {
        let never = TestServer::start(vec![Reply::Never]);
        let dir = new_folder();
        let w = world_in(&dir);
        // Its report is on its way.
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.set("ownKey", &never);
        w.session.start().await.unwrap();
        w.hear("The price is forty, and we have until May to say yes.");
        let m = w.session.finish().await.unwrap();
        until("the report", || never.requests().len() == 1).await;
        let still = "Meetingly is still writing the report or the feedback. Delete it when that is done.";
        assert_eq!(w.delete(&m.id).await, Err(still.into()));
        // So is the feedback of a practice.
        let said = |channel: &str, text: &str| Segment { text: text.into(), channel: Some(channel.into()), ..Default::default() };
        w.meetings.save(Meeting { id: "p".into(), kind: Some("practice".into()), transcript: vec![said("them", "Why us?"), said("you", "It works")], ..Default::default() }, false);
        w.practice.write_feedback("p").unwrap();
        until("the feedback", || never.requests().len() == 2).await;
        assert_eq!(w.delete("p").await, Err(still.into()));
        assert!(w.meetings.list().len() == 2 && Path::new(&w.meetings.get(&m.id).unwrap().text_file.unwrap().path).exists());

        // The one that is going on, also when somebody has its number.
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 64_000]);
        w.hear("And now to the next point.");
        let running = w.session.draft().unwrap();
        assert_eq!(w.delete(&running.id).await, Err("This meeting is still going on. It can be deleted when it is over.".into()));
        let done = w.session.finish().await.unwrap();
        w.recordings.written().await;
        assert!(done.id == running.id && w.recordings.of(&done.id).is_some());
    }

    #[tokio::test]
    async fn no_report_begins_for_a_meeting_that_is_being_deleted_and_none_brings_it_back() {
        let answers = TestServer::start(vec![Reply::Text("**TITLE:**\nPrices\n\n**OVERVIEW:**\nForty.")]);
        let dir = new_folder();
        let w = world_in(&dir);
        let m = w.meeting("The price is forty, and we have until May to say yes.").await;
        w.set("ownKey", &answers);
        // The deletion waits for whoever writes the recordings, and the button is pressed meanwhile.
        let deletion = w.deletion();
        let mut deleting = Box::pin(deletion.delete(&m.id));
        let held = w.recordings.held();
        assert!(futures_util::poll!(deleting.as_mut()).is_pending());
        w.reports.make(&m.id, false).unwrap();
        drop(held);
        assert_eq!(deleting.await, Ok(None));
        until("the end of the report", || !w.reports.is_running(&m.id)).await;
        assert_eq!((w.meetings.list().len(), answers.requests().len()), (0, 0));
        // It was to be resumed at this start, and is gone by then.
        w.reports.generate(&m.id).await;
        assert_eq!((w.meetings.list().len(), answers.requests().len()), (0, 0));
    }

    #[tokio::test]
    async fn nothing_of_a_deleted_meeting_goes_along_with_a_question() {
        let main = TestServer::start(vec![Reply::Text("It was forty [1].")]);
        let dir = new_folder();
        let w = world_in(&dir);
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        let other = w.meeting("The weather is nice today, and it stays like that.").await;
        let m = w.meeting("CHESTNUT is the name that we have agreed on for it.").await;
        w.set("ownKey", &main);
        let asked = |question: &'static str| async {
            w.ask(&main, question).await;
            main.requests().last().unwrap().contains("CHESTNUT")
        };
        // Until it is deleted its words go along: with a new question in the chat, and with one about all meetings.
        assert!(asked("What was the name?").await);
        w.ask_meetings("Which name was it?", None, false).await.unwrap();
        assert!(main.requests().last().unwrap().contains("CHESTNUT"));

        w.delete(&m.id).await.unwrap();
        let before = main.requests().len();
        assert!(!asked("And how do we go on?").await);
        w.ask_meetings("Who said that?", None, false).await.unwrap();
        assert!(!main.requests()[before..].iter().any(|request| request.contains("CHESTNUT") || request.contains("Which name was it?")), "nor the answers about it");

        // Another one that was deleted takes nothing from the meeting that was the last.
        let last = w.meeting("HAZELNUT is the name that we have agreed on for it.").await;
        w.delete(&other.id).await.unwrap();
        w.ask(&main, "What was the name again?").await;
        assert!(main.requests().last().unwrap().contains("HAZELNUT") && w.meetings.get(&last.id).is_some());
    }

    #[tokio::test]
    async fn the_answer_names_a_damaged_archive_that_can_still_have_the_words() {
        let dir = new_folder();
        let w = world_in(&dir);
        let [first, second] = [w.meeting("The price is forty, and we have until May to say yes.").await, w.meeting("The weather is nice today, and it stays like that.").await];
        assert_eq!(w.delete(&first.id).await, Ok(None));
        let name = "meetings.json.damaged-2026-12-28-101500";
        std::fs::write(dir.join(name), "[{").unwrap();
        let line = w.delete(&second.id).await.unwrap().unwrap();
        assert!(line.starts_with("It is deleted.") && line.contains(name), "{line}");
        assert!(dir.join(name).exists(), "it has other meetings too");
    }

    #[tokio::test]
    async fn a_meeting_with_an_id_that_no_folder_can_have_is_refused_before_anything_is_gone() {
        let dir = new_folder();
        let w = world_in(&dir);
        let m = w.meeting("The price is forty, and we have until May to say yes.").await;
        w.meetings.save(Meeting { id: "../odd".into(), ..m.clone() }, true);
        assert!(w.delete("../odd").await.is_err());
        assert!(w.meetings.get("../odd").is_some() && Path::new(&m.text_file.unwrap().path).exists());
    }

    #[tokio::test]
    async fn an_older_meeting_takes_its_file_along_private_or_not() {
        let dir = new_folder();
        let w = world_in(&dir);
        for private in [true, false] {
            keep_local(&w.session, private);
            let m = w.meeting("The price is forty, and we have until May to say yes.").await;
            let TextFile { path, .. } = m.text_file.unwrap();
            // As an earlier version has stored it, and its report has renamed it.
            w.meetings.update(&m.id, true, |m| (m.text_file, m.title) = (None, "Prices".into()));
            assert_eq!(w.delete(&m.id).await, Ok(None));
            assert!(!Path::new(&path).exists());
        }
    }

    #[tokio::test]
    async fn a_meeting_that_the_account_has_too_is_deleted_there() {
        let dir = new_folder();
        let w = world_in(&dir);
        let m = w.meeting("The price is forty, and we have until May to say yes.").await;
        let refused = Deletion { in_account: &|m| m.title.contains("price"), ..w.deletion() }.delete(&m.id).await.unwrap_err();
        assert!(refused.contains("account"), "{refused}");
        assert!(w.meetings.get(&m.id).is_some() && w.recordings.of(&m.id).is_some() && Path::new(&m.text_file.unwrap().path).exists());
    }
}
