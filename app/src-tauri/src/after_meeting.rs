//! What the user does with the report of a meeting: keeps it as a PDF (report_pdf.rs), sends it by mail (mail_draft.rs), puts
//! its tasks into the Reminders app (reminders.rs). Each begins with a press, and nothing here happens by itself. A practice
//! has none of it, and neither has a meeting without a report.

use crate::archive::has_report;
use crate::calendar::Access;
use crate::desktop::Desktop;
use crate::disk;
use crate::evidence;
use crate::i18n::{locale, t};
use crate::mail_draft::{self, addressed, mailto, recipients, Draft, MailLink};
use crate::meetings::{Meeting, MeetingStore};
use crate::reminders::{self, Reminder, Reminders};
use crate::report_pdf::{self, Printer};
use crate::reports::ReportGenerator;
use crate::settings::SettingsStore;
use crate::transcript_files::date;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::AppHandle;

pub struct AfterMeeting {
    pub meetings: Arc<MeetingStore>,
    pub settings: Arc<SettingsStore>,
    /// It knows which model may read a meeting.
    pub reports: Arc<ReportGenerator>,
    pub desktop: Arc<dyn Desktop>,
    pub printer: Arc<dyn Printer>,
    pub reminders: Arc<dyn Reminders>,
    /// Held while tasks are added, so that a second press finds the marks of the first.
    pub adding: tokio::sync::Mutex<()>,
    /// Held while the dialog is open and the PDF is made.
    pub saving: tokio::sync::Mutex<()>,
}

impl AfterMeeting {
    /// None where the app has neither a printer nor a clipboard of its own. A smoke run opens nothing and asks nobody: its
    /// files go into a folder, and there are no reminders.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn of_this_computer(app: &AppHandle, meetings: &Arc<MeetingStore>, settings: &Arc<SettingsStore>, reports: &Arc<ReportGenerator>) -> Option<Arc<AfterMeeting>> {
        let (desktop, reminders): (Arc<dyn Desktop>, Arc<dyn Reminders>) = match crate::smoke::pdf_folder() {
            Some(folder) => (Arc::new(crate::desktop::Folder(folder)), Arc::new(reminders::NoReminders)),
            None => (Arc::new(crate::desktop::mac::MacDesktop::new(app.clone(), settings.clone())), reminders::of_this_computer()),
        };
        report_pdf::web_view::remove_left_behind(&std::env::temp_dir());
        let printer = Arc::new(report_pdf::web_view::WebPrinter);
        Some(Arc::new(AfterMeeting { meetings: meetings.clone(), settings: settings.clone(), reports: reports.clone(), desktop, printer, reminders, adding: Default::default(), saving: Default::default() }))
    }

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    pub fn of_this_computer(_app: &AppHandle, _meetings: &Arc<MeetingStore>, _settings: &Arc<SettingsStore>, _reports: &Arc<ReportGenerator>) -> Option<Arc<AfterMeeting>> {
        None
    }

    /// `Feature` in shared/types.ts.
    pub fn features(&self) -> Vec<&'static str> {
        let has_reminders = self.reminders.access() != Access::Absent;
        ["pdf", "mail"].into_iter().chain(has_reminders.then_some("reminders")).collect()
    }

    fn reported(&self, id: &str) -> Result<Meeting, String> {
        let meeting = self.meetings.get(id).ok_or_else(|| t("This meeting could not be found."))?;
        if meeting.is_practice() || !has_report(&meeting) {
            return Err(t("This meeting has no report."));
        }
        Ok(meeting)
    }

    /// Asks where the PDF goes, and puts it there. False when the user has changed their mind.
    pub async fn save_pdf(&self, id: &str) -> Result<bool, String> {
        let name = report_pdf::file_name(&self.reported(id)?);
        let _one_dialog = self.saving.try_lock().map_err(|_| t("A PDF is being saved already. Finish that first."))?;
        let place = self.desktop.place_for_pdf(&name).await.ok_or_else(|| t("The save dialog could not be shown. Try again."))?;
        let Some(file) = place else { return Ok(false) };
        // Read again: the dialog can stay open for a long time.
        let meeting = self.reported(id)?;
        let html = report_pdf::html(&meeting, &self.settings.get().user_name);
        let pdf = self.printer.pdf(&meeting.title, html).await.ok_or_else(|| t("The PDF could not be made. Try again."))?;
        report_pdf::store(&file, &pdf).map_err(|e| {
            // Not where: the user can have named the file after the meeting.
            crate::warn!("pdf", "it could not be saved: {e}");
            format!("{} {}", t("The PDF could not be saved."), disk::why(&e))
        })?;
        crate::info!("pdf", "saved, {} bytes", pdf.len());
        Ok(true)
    }

    /// Asks the model that writes the reports for a mail about this one: `MailDraft` in shared/types.ts.
    pub async fn write_mail(&self, id: &str) -> Result<Value, String> {
        let meeting = self.reported(id)?;
        let writer = self.reports.writer(&meeting)?;
        let settings = self.settings.get();
        let report = meeting.summary.as_ref().unwrap_or(&Value::Null);
        let (subject, body) = mail_draft::write(&writer, report, meeting.start_time, &settings.output_language, &settings.user_name).await?;
        crate::info!("mail", "a draft of {} characters", body.chars().count());
        // Of the report that it was written from. The page says which of them nobody has confirmed by now.
        let names: Vec<&String> = meeting.reported.iter().flat_map(|reported| &reported.names).collect();
        Ok(json!({ "subject": subject, "body": body, "to": recipients(&self.reported(id)?), "names": names }))
    }

    /// Hands the draft to the mail program, as the user has changed it. The recipients are the guests of the meeting, and
    /// nobody else can put one in. The answer is `MailHandover` in shared/types.ts.
    pub async fn open_mail(&self, id: &str, subject: &str, body: &str) -> Result<Value, String> {
        let to = recipients(&self.reported(id)?);
        self.open(&Draft { subject: subject.into(), body: body.into(), to }).await
    }

    async fn open(&self, draft: &Draft) -> Result<Value, String> {
        let (link, is_whole, may_be_cut) = match mailto(draft) {
            MailLink::Whole(link) => (link, true, false),
            MailLink::WholeAndCopied(link) => (link, true, true),
            MailLink::OnlySubject(link) => (link, false, false),
        };
        // Before the mail program comes, so that its window is not without a text.
        let is_copied = (may_be_cut || !is_whole) && self.desktop.copy(&draft.body);
        if !is_whole && !is_copied {
            return Err(t("The mail is too long to hand over, and it could not be copied either. Select its text and copy it."));
        }
        if !self.desktop.open(&link).await {
            return Err(t("No mail program has opened it. Copy the text and paste it where you write your mails."));
        }
        let is_without_guests = addressed(&draft.to).is_none();
        crate::info!("mail", "handed over: whole={is_whole} may be cut={may_be_cut} copied={is_copied} without guests={is_without_guests}");
        Ok(json!({ "whole": is_whole, "mayBeCut": may_be_cut, "copied": is_copied, "withoutGuests": is_without_guests }))
    }

    /// Also for a dialog that is open.
    pub fn set_stealth(&self, is_on: bool) {
        self.desktop.set_stealth(is_on);
    }

    /// Adds these tasks of the report and marks them in the meeting. Those that are marked already are left out. How many were
    /// added. They come as their texts: a report that was written again has other tasks in the same places.
    pub async fn add_reminders(&self, id: &str, wanted: &[String]) -> Result<usize, String> {
        let _one_at_a_time = self.adding.lock().await;
        let meeting = self.reported(id)?;
        let report = meeting.summary.clone().unwrap_or_default();
        let owners = evidence::stored(&report).1;
        let tasks: Vec<&str> = report["actionItems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !wanted.iter().all(|task| tasks.contains(&task.as_str())) {
            return Err(t("The report has been written again meanwhile. Look at its tasks and choose once more."));
        }
        // Of two with the same text each one counts for itself.
        let mut left: Vec<&str> = wanted.iter().map(String::as_str).collect();
        let mut is_wanted = |i: &usize| left.iter().position(|task| *task == tasks[*i]).map(|at| left.swap_remove(at)).is_some();
        let chosen: Vec<usize> = (0..tasks.len()).filter(|i| !meeting.reminded.contains(i) && is_wanted(i)).collect();
        if chosen.is_empty() {
            return Ok(0);
        }
        let note = format!("{}\n{}", meeting.title, date(meeting.start_time, &locale())).trim().to_string();
        let reminder = |&i: &usize| Reminder { title: reminders::title(tasks[i], owners[i].as_str()), note: note.clone() };
        reminders::add(&*self.reminders, chosen.iter().map(reminder).collect()).await?;
        // The report can have been written again while macOS asked for the permission.
        let mut added = [meeting.reminded, chosen.clone()].concat();
        added.sort_unstable();
        self.meetings.update(id, true, |m| {
            let is_the_same = m.summary.as_ref() == Some(&report);
            m.reminded = if is_the_same { added } else { reminders::follow(Some(&report), &added, m.summary.as_ref().unwrap_or(&Value::Null)) };
        });
        Ok(chosen.len())
    }
}

#[cfg(test)]
pub(crate) mod tests;
