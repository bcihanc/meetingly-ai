//! What follows a finished meeting in the background: its people, its packed sound and its report.
//!
//! Nothing of it begins when the app is on its way out, because it would be cut short and done again. A report would then be
//! asked for twice, and the first time without the people. The next start does it (`background_start` in app.rs).

use crate::people::People;
use crate::recordings::Recordings;
use crate::reports::ReportGenerator;
use std::sync::{Arc, Mutex};

pub struct Finished {
    people: Arc<People>,
    recordings: Arc<Recordings>,
    reports: Arc<ReportGenerator>,
    left: Mutex<Vec<String>>,
}

impl Finished {
    pub fn new(people: Arc<People>, recordings: Arc<Recordings>, reports: Arc<ReportGenerator>) -> Finished {
        Finished { people, recordings, reports, left: Mutex::default() }
    }

    /// The archive has the meeting.
    pub fn go_on(&self, id: &str, leaving: bool) {
        if leaving {
            self.left.lock().unwrap().push(id.into());
            return;
        }
        // First, because the report waits for them.
        self.people.after_meeting(id);
        self.recordings.after_meeting(id);
        self.reports.after_meeting(id);
    }

    /// The app was `leaving` and stays after all.
    pub fn stay(&self) {
        let left = std::mem::take(&mut *self.left.lock().unwrap());
        left.iter().for_each(|id| self.go_on(id, false));
    }
}

#[cfg(test)]
mod tests {
    use crate::privacy_tests::{new_folder, world_in, World};
    use crate::session::tests::until;
    use crate::test_server::{Reply, TestServer};
    use std::sync::atomic::Ordering;

    async fn is_done(w: &World, id: &str) {
        until("the people and the report", || !w.people.is_finding(id) && !w.reports.is_running(id)).await;
        let folder = w.recordings.folder(id).unwrap();
        until("the packed sound", || folder.join("sound.m4a").exists() && !folder.join("sound.wav").exists()).await;
        let m = w.meetings.get(id).unwrap();
        assert!(m.summary.is_some() && !m.people.is_empty(), "{m:?}");
    }

    #[tokio::test]
    async fn on_its_way_out_the_app_leaves_everything_to_the_next_start_and_asks_for_one_report() {
        for stays in [false, true] {
            let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt was agreed.")]);
            let dir = new_folder();
            let w = world_in(&dir);
            w.set("ownKey", &server);
            w.leaving.store(true, Ordering::SeqCst);
            let id = w.short_talk().await.id;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            assert!(!w.people.is_finding(&id) && !w.reports.is_running(&id) && w.meetings.get(&id).unwrap().status == "processing");
            assert!(server.requests().is_empty(), "the next start asks for it, with the people");

            let now = if stays {
                w.finished.stay();
                w.finished.stay(); // once
                w
            } else {
                let next = world_in(&dir);
                *next.ear.answers.lock().unwrap() = std::mem::take(&mut *w.ear.answers.lock().unwrap());
                next.people.resume();
                next.reports.resume_unfinished().await;
                next.recordings.tidy(&next.meetings, &next.unfinished).await;
                next
            };
            is_done(&now, &id).await;
            assert_eq!(server.requests().len(), 1, "stays: {stays}");
        }
    }
}
