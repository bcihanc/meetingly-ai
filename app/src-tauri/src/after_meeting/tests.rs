use super::*;
use crate::desktop::tests::MadeUp as MadeUpDesktop;
use crate::llm::Llm;
use crate::meeting_event::{put, tests::{for_event, guest}};
use crate::meetings::{Person, Reported, Segment, TextFile};
use crate::private_model::PrivateModelService;
use crate::reminders::tests::MadeUp as MadeUpReminders;
use crate::settings::{Meta, Origin};
use crate::test_server::{Reply, TestServer};
use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Mutex;

const MAIL: &str = "**SUBJECT:**\nBütçe kararı\n\n**MAIL:**\nMerhaba,\n\nBütçe onaylandı.\n\nSaygılarımla,\nCihan Cengiz";

/// A printer that keeps the HTML. None: it does not work.
#[derive(Default)]
pub struct MadeUpPrinter {
    printed: Mutex<Vec<String>>,
    gives: Option<&'static [u8]>,
}

#[async_trait::async_trait]
impl Printer for MadeUpPrinter {
    async fn pdf(&self, _title: &str, html: String) -> Option<Vec<u8>> {
        self.printed.lock().unwrap().push(html);
        self.gives.map(<[u8]>::to_vec)
    }
}

struct World {
    after: AfterMeeting,
    desktop: Arc<MadeUpDesktop>,
    printer: Arc<MadeUpPrinter>,
    reminders: Arc<MadeUpReminders>,
}

fn world_with(desktop: MadeUpDesktop, reminders: MadeUpReminders, pdf: Option<&'static [u8]>) -> World {
    let dir = crate::test_dir::test_dir("after");
    let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "tr".into() }));
    settings.update(&json!({ "outputLanguage": "tr", "userName": "Cihan Cengiz" }), Origin::Local);
    let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
    let reports = ReportGenerator::new(Arc::new(Llm::new(settings.clone())), PrivateModelService::new(settings.clone()), meetings.clone(), settings.clone());
    let (desktop, printer, reminders) = (Arc::new(desktop), Arc::new(MadeUpPrinter { printed: Default::default(), gives: pdf }), Arc::new(reminders));
    let after = AfterMeeting { meetings, settings, reports, desktop: desktop.clone(), printer: printer.clone(), reminders: reminders.clone(), adding: Default::default(), saving: Default::default() };
    after.meetings.save(meeting("m"), false);
    World { after, desktop, printer, reminders }
}

fn world() -> World {
    world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::Connected), Some(b"%PDF"))
}

fn report() -> Value {
    let proof = json!({ "places": [{ "n": 0, "seg": 0, "from": 1000.0, "you": false }], "unsure": false });
    json!({
        "title": "Bütçe görüşmesi", "overview": "Yeni yılın bütçesi konuşuldu.", "language": "tr", "generatedAt": 1,
        "keyPoints": [], "decisions": ["Bütçe onaylandı", "KAYNAKSIZ karar"], "nextSteps": [], "followUpQuestions": [], "topics": [],
        "actionItems": ["You: teklifi gönder", "Ayşe: sözleşmeyi hazırlar", "sunumu güncelle"], "owners": ["You", "Ayşe Yılmaz", null],
        "evidence": { "keyPoints": [], "decisions": [proof, null], "nextSteps": [], "followUpQuestions": [], "topics": [], "actionItems": [proof, proof, proof] }
    })
}

/// The texts of these tasks in it, as the page sends them.
fn tasks(places: &[usize]) -> Vec<String> {
    places.iter().map(|&i| report()["actionItems"][i].as_str().unwrap().into()).collect()
}

/// Its transcript, its text file and its guests all have the word DÖKÜM.
fn meeting(id: &str) -> Meeting {
    let said = |text: &str| Segment { text: text.into(), channel: Some("them".into()), speaker: Some(0), ..Default::default() };
    Meeting {
        id: id.into(),
        title: "Bütçe görüşmesi".into(),
        language: "tr".into(),
        status: "completed".into(),
        start_time: 1_798_538_400_000.0,
        duration: 60_000.0,
        transcript: vec![said("DÖKÜM: bütçeyi onaylayalım mı")],
        text_file: Some(TextFile { path: "/Users/x/Documents/DÖKÜM.txt".into(), print: String::new(), renaming: None }),
        people: vec![Person { speaker: 0, name: Some("Ayşe Yılmaz".into()), confirmed: false, ..Default::default() }],
        reported: Some(Reported { names: vec!["Ayşe Yılmaz".into()], guests: vec![], print: String::new() }),
        summary: Some(report()),
        ..Default::default()
    }
}

impl World {
    fn set(&self, slot: &str, server: &TestServer) {
        self.after.settings.update(&json!({ slot: { "baseUrl": server.url, "model": "m", "key": "" } }), Origin::Local);
    }

    fn change(&self, f: impl FnOnce(&mut Meeting)) {
        self.after.meetings.update("m", true, f);
    }

    /// These tasks of `report`.
    async fn add(&self, places: &[usize]) -> Result<usize, String> {
        self.after.add_reminders("m", &tasks(places)).await
    }

    fn reminded(&self) -> Vec<usize> {
        self.after.meetings.get("m").unwrap().reminded
    }
}

#[tokio::test]
async fn the_model_gets_the_report_and_nothing_else_of_the_meeting() {
    let main = TestServer::start(vec![Reply::Text(MAIL)]);
    let w = world();
    w.set("ownKey", &main);
    let draft = w.after.write_mail("m").await.unwrap();
    assert_eq!(draft, json!({ "subject": "Bütçe kararı", "body": "Merhaba,\n\nBütçe onaylandı.\n\nSaygılarımla,\nCihan Cengiz", "to": [], "report": 1.0, "cut": false }));
    let request = main.requests().remove(0);
    for text in ["Yeni yılın bütçesi konuşuldu.", "Bütçe onaylandı", "You: teklifi gönder", "Cihan Cengiz", "Respond in Turkish"] {
        assert!(request.contains(text), "{text}: {request}");
    }
    for text in ["DÖKÜM", "KAYNAKSIZ", "@"] {
        assert!(!request.contains(text), "{text}: {request}");
    }
    assert!(w.desktop.done().is_empty(), "writing a draft opens nothing");
}

/// Title and guests of the event all have the word TAKVİM.
#[tokio::test]
async fn the_guests_get_the_mail_and_the_model_hears_nothing_of_them() {
    let main = TestServer::start(vec![Reply::Text(MAIL)]);
    let w = world();
    w.set("ownKey", &main);
    w.change(|m| put(m, Some(for_event("TAKVİM ayse@example.com", vec![guest("Can TAKVİM", "ayse@example.com"), guest("", "can@example.com")]))));
    assert_eq!(w.after.write_mail("m").await.unwrap()["to"], json!(["ayse@example.com", "can@example.com"]));
    let request = main.requests().remove(0);
    assert!(!request.contains("TAKVİM") && !request.contains('@'), "{request}");
    w.after.open_mail("m", "Bütçe", "Merhaba").await.unwrap();
    assert!(w.desktop.done()[0].starts_with("open mailto:ayse@example.com,can@example.com?"));
    // Not this meeting: also when the draft was written before.
    w.change(|m| put(m, None));
    w.after.open_mail("m", "Bütçe", "Merhaba").await.unwrap();
    assert!(w.desktop.done()[0].starts_with("open mailto:?"));
}

/// "Ayşe: …" in the report is the other one then. Nobody tells the model that this is the user, as in the request for the report.
#[tokio::test]
async fn somebody_else_with_the_name_of_the_user_does_not_become_the_writer_of_the_mail() {
    let main = TestServer::start(vec![Reply::Text("SUBJECT: Bütçe\nMAIL:\nMerhaba,\n\nBütçe onaylandı.\n\nSaygılarımla,")]);
    let w = world();
    w.set("ownKey", &main);
    for (user, confirmed) in [("ayşe yılmaz", false), ("ayşe yılmaz", true), ("ayşe", true)] {
        w.after.settings.update(&json!({ "userName": user }), Origin::Local);
        w.change(|m| m.people[0].confirmed = confirmed);
        let draft = w.after.write_mail("m").await.unwrap();
        let request = main.requests().pop().unwrap();
        assert!(request.contains("without a name and without a placeholder") && !request.contains(user), "{request}");
        assert!(draft["body"].as_str().unwrap().ends_with(&format!("Saygılarımla,\n{user}")), "the app signs it: {draft}");
    }
}

/// The page shows the names that are open in the report. A draft that was written from an older one can have others.
#[tokio::test]
async fn a_draft_says_which_report_it_was_written_from() {
    let main = TestServer::start(vec![Reply::Text(MAIL)]);
    let w = world();
    w.set("ownKey", &main);
    // The model has the report already when a new one takes its place.
    let (draft, _) = tokio::join!(w.after.write_mail("m"), async { w.change(|m| m.summary.as_mut().unwrap()["generatedAt"] = json!(2)) });
    assert_eq!((&draft.unwrap()["report"], main.requests().len()), (&json!(1.0), 1));
    let page = crate::archive::view(&w.after.meetings.get("m").unwrap());
    assert_eq!(w.after.write_mail("m").await.unwrap()["report"], page["summary"]["generatedAt"]);
}

#[tokio::test]
async fn the_mail_about_a_private_meeting_comes_from_the_private_model_alone() {
    let (main, private) = (TestServer::start(vec![Reply::Text(MAIL)]), TestServer::start(vec![Reply::Text(MAIL)]));
    let w = world();
    w.set("ownKey", &main);
    w.change(|m| m.local_only = Some(true));
    assert_eq!(w.after.write_mail("m").await.unwrap_err(), "Set a private model in Settings first.");
    w.set("privateModel", &private);
    assert_eq!(w.after.write_mail("m").await.unwrap()["subject"], "Bütçe kararı");
    assert_eq!((main.requests().len(), private.requests().len()), (0, 1));

    // Too much for a small context: it says so, and does not leave a part out.
    let long: Vec<String> = (0..12).map(|i| format!("karar {i} {}", "uzun ".repeat(100))).collect();
    w.change(|m| {
        let report = m.summary.as_mut().unwrap();
        report["decisions"] = json!(long);
        report["evidence"] = Value::Null;
    });
    w.after.settings.update(&json!({ "privateModel": { "baseUrl": private.url, "model": "m", "key": "", "contextTokens": 2048 } }), Origin::Local);
    assert!(w.after.write_mail("m").await.unwrap_err().contains("context size is too small"));
    assert_eq!((main.requests().len(), private.requests().len()), (0, 1));
}

#[tokio::test]
async fn a_draft_that_was_cut_off_is_kept_and_says_so() {
    let server = TestServer::start(vec![Reply::Cut("**SUBJECT:**\nBütçe\n\n**MAIL:**\nMerhaba, bütçe"), Reply::Text("**SUBJECT:**\nBütçe\n\n**MAIL:**\nMerhaba"), Reply::Cut("**SUBJECT:**\nBü")]);
    let w = world();
    w.set("ownKey", &server);
    let cut = w.after.write_mail("m").await.unwrap();
    assert!(cut["body"].as_str().unwrap().starts_with("Merhaba, bütçe") && cut["cut"] == true, "{cut}");
    assert_eq!(w.after.write_mail("m").await.unwrap()["cut"], false);
    assert_eq!(w.after.write_mail("m").await.unwrap_err(), "The model wrote no mail. Try again, or use another model.");
}

#[tokio::test]
async fn a_draft_that_fails_says_why() {
    let w = world();
    assert!(w.after.write_mail("m").await.unwrap_err().contains("Add your API key"));
    let empty = TestServer::start(vec![Reply::Text("**SUBJECT:**\nBütçe\n\n**MAIL:**\n")]);
    w.set("ownKey", &empty);
    assert_eq!(w.after.write_mail("m").await.unwrap_err(), "The model wrote no mail. Try again, or use another model.");
    // What a server repeats of the request stays out.
    w.set("ownKey", &TestServer::start(vec![Reply::EchoAll(400)]));
    let error = w.after.write_mail("m").await.unwrap_err();
    assert!(!error.contains("Bütçe"), "{error}");
}

fn handed(whole: bool, may_be_cut: bool, copied: bool) -> Result<Value, String> {
    Ok(json!({ "whole": whole, "mayBeCut": may_be_cut, "copied": copied, "withoutGuests": false }))
}

#[tokio::test]
async fn a_mail_goes_along_whole_and_a_long_one_onto_the_clipboard_as_well() {
    let w = world();
    assert_eq!(w.after.open_mail("m", "Bütçe", "Merhaba").await, handed(true, false, false));
    assert_eq!(w.desktop.done(), ["open mailto:?subject=B%C3%BCt%C3%A7e&body=Merhaba"], "the clipboard of the user stays");
    let long = "Merhaba uzun metin ".repeat(100);
    assert_eq!(w.after.open_mail("m", "Bütçe", &long).await, handed(true, true, true));
    let done = w.desktop.done();
    assert!(done[0] == format!("copy {long}") && done[1].starts_with("open mailto:?subject=B%C3%BCt%C3%A7e&body=Merhaba%20uzun"), "first the clipboard: {done:?}");
    let very_long = long.repeat(5);
    assert_eq!(w.after.open_mail("m", "Bütçe", &very_long).await, handed(false, false, true));
    assert_eq!(w.desktop.done(), [format!("copy {very_long}"), "open mailto:?subject=B%C3%BCt%C3%A7e".into()]);

    // The guests, once a meeting has any. Too many for a link are left out, and the page says so.
    let draft = |body: &str, guests: usize| Draft { subject: "Bütçe".into(), body: body.into(), to: (0..guests).map(|i| format!("guest{i}@example.com")).collect() };
    for body in ["Merhaba", &long, &very_long] {
        assert_eq!(w.after.open(&draft(body, 2)).await.unwrap()["withoutGuests"], false);
        assert!(w.desktop.done().pop().unwrap().starts_with("open mailto:guest0@example.com,guest1@example.com?subject="));
        assert_eq!(w.after.open(&draft(body, 200)).await.unwrap()["withoutGuests"], true);
        assert!(w.desktop.done().pop().unwrap().starts_with("open mailto:?subject="));
    }
}

/// The mail program can have cut it off, and then the user has the rest nowhere but in the draft.
#[tokio::test]
async fn a_long_mail_goes_along_without_the_clipboard_and_the_page_hears_of_it() {
    let w = world_with(MadeUpDesktop { has_no_clipboard: true, ..Default::default() }, MadeUpReminders::with(Access::Connected), None);
    assert_eq!(w.after.open_mail("m", "Bütçe", &"a".repeat(3000)).await, handed(true, true, false));
    assert!(w.desktop.done()[1].starts_with("open mailto:"));
}

#[tokio::test]
async fn a_text_that_could_not_be_copied_opens_no_empty_mail() {
    let w = world_with(MadeUpDesktop { is_broken: true, ..Default::default() }, MadeUpReminders::with(Access::Connected), None);
    assert!(w.after.open_mail("m", "Bütçe", "Merhaba").await.unwrap_err().contains("No mail program has opened it"));
    w.desktop.done();
    let long = "a".repeat(9000);
    assert!(w.after.open_mail("m", "Bütçe", &long).await.unwrap_err().contains("could not be copied"));
    assert_eq!(w.desktop.done(), [format!("copy {long}")]);
}

#[tokio::test]
async fn tasks_are_added_once_and_marked() {
    let w = world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::NotAsked), None);
    // Two presses, the second one while macOS still asks.
    let (first, second) = tokio::join!(w.add(&[0, 2]), w.add(&[0, 1]));
    assert_eq!((first, second), (Ok(2), Ok(1)));
    assert_eq!(w.reminders.titles(), ["teklifi gönder", "sunumu güncelle", "Ayşe: sözleşmeyi hazırlar"]);
    let (list, one) = w.reminders.added.lock().unwrap()[0].clone();
    assert!(list == "new 1" && one.note.starts_with("Bütçe görüşmesi\nDecember 29, 2026 at "), "{list} {one:?}");
    assert_eq!((w.reminded(), w.reminders.asked.load(SeqCst)), (vec![0, 1, 2], 1));
    assert_eq!(w.add(&[0, 1, 2]).await, Ok(0));
    assert_eq!(w.reminders.titles().len(), 3);
}

#[tokio::test]
async fn what_was_not_added_is_not_marked() {
    let w = world_with(MadeUpDesktop::default(), MadeUpReminders { says: Some(Access::Refused), ..MadeUpReminders::with(Access::NotAsked) }, None);
    assert!(w.add(&[0]).await.unwrap_err().contains("Privacy & Security → Reminders"));
    *w.reminders.access.lock().unwrap() = Access::Connected;
    *w.reminders.fails.lock().unwrap() = true;
    assert!(w.add(&[0]).await.is_err());
    assert!(w.reminded().is_empty());
    *w.reminders.fails.lock().unwrap() = false;
    assert_eq!(w.add(&[0]).await, Ok(1));
}

#[tokio::test]
async fn the_marks_follow_a_report_that_is_written_again() {
    const AGAIN: &str = "**TITLE:**\nBütçe\n\n**ACTION ITEMS:**\n- salonu ayırt [0]\n- You: teklifi gönder [0]\n- Mehmet: sunumu güncelle [0]";
    let main = TestServer::start(vec![Reply::Text(AGAIN)]);
    let w = world();
    w.set("ownKey", &main);
    w.add(&[0, 2]).await.unwrap();
    w.after.reports.make("m", true).unwrap();
    let written = || w.after.meetings.get("m").unwrap().summary.unwrap()["actionItems"][0] == "salonu ayırt";
    crate::session::tests::until("the new report", written).await;
    assert_eq!(w.reminded(), [1], "the third one is another task now");

    // One that is written while macOS asks.
    let w = world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::NotAsked), None);
    let write = async {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        w.change(|m| m.summary.as_mut().unwrap()["actionItems"] = json!(["x", "y", "You: teklifi gönder"]));
    };
    let (added, ()) = tokio::join!(w.add(&[0]), write);
    assert_eq!((added, w.reminded()), (Ok(1), vec![2]));
}

/// The same place is another task then, which nobody has chosen.
#[tokio::test]
async fn a_press_that_waits_adds_nothing_of_a_report_that_has_come_meanwhile() {
    let w = world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::NotAsked), None);
    let write = async {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        w.change(|m| m.summary.as_mut().unwrap()["actionItems"] = json!(["You: teklifi gönder", "Ayşe: kirayı öder", "x"]));
    };
    let (first, second, ()) = tokio::join!(w.add(&[0]), w.add(&[0, 1]), write);
    assert_eq!(first, Ok(1));
    assert!(second.unwrap_err().contains("written again meanwhile"));
    assert_eq!((w.reminders.titles(), w.reminded()), (vec!["teklifi gönder".to_string()], vec![0]));
}

#[tokio::test]
async fn of_two_tasks_with_the_same_text_each_is_added_by_its_own_box() {
    let w = world();
    w.change(|m| m.summary.as_mut().unwrap()["actionItems"] = json!(["ofisi ara", "ofisi ara", "x"]));
    let one = || ["ofisi ara".to_string()];
    assert_eq!((w.after.add_reminders("m", &one()).await, w.reminded()), (Ok(1), vec![0]));
    assert_eq!((w.after.add_reminders("m", &one()).await, w.reminded()), (Ok(1), vec![0, 1]));
    assert_eq!(w.after.add_reminders("m", &one()).await, Ok(0));
}

#[tokio::test]
async fn only_one_dialog_is_open_and_one_that_cannot_be_shown_says_so() {
    let w = world();
    let (first, second) = tokio::join!(w.after.save_pdf("m"), w.after.save_pdf("m"));
    assert_eq!(first, Ok(false));
    assert!(second.unwrap_err().contains("being saved already"));
    assert_eq!(w.desktop.done().len(), 1);
    assert_eq!(w.after.save_pdf("m").await, Ok(false), "and then the next one");

    let w = world_with(MadeUpDesktop { is_broken: true, ..Default::default() }, MadeUpReminders::with(Access::Connected), Some(b"%PDF"));
    assert!(w.after.save_pdf("m").await.unwrap_err().contains("could not be shown"));
}

#[tokio::test]
async fn a_pdf_goes_where_the_user_wants_it() {
    let dir = crate::test_dir::test_dir("after-pdf");
    std::fs::create_dir_all(&dir).unwrap();
    let desktop = |place: Option<PathBuf>| MadeUpDesktop { place, ..Default::default() };
    let reminders = || MadeUpReminders::with(Access::Connected);

    let w = world_with(desktop(Some(dir.join("a.pdf"))), reminders(), Some(b"%PDF"));
    assert_eq!(w.after.save_pdf("m").await, Ok(true));
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), b"%PDF");
    let asked = w.desktop.done();
    assert!(asked.len() == 1 && asked[0].starts_with("ask 2026-12-29 ") && asked[0].ends_with(" Bütçe görüşmesi.pdf"), "{asked:?}");
    let html = w.printer.printed.lock().unwrap().remove(0);
    assert!(html.contains("Bütçe onaylandı") && html.contains("Cihan Cengiz: teklifi gönder") && !html.contains("DÖKÜM"));

    let w = world_with(desktop(None), reminders(), Some(b"%PDF"));
    assert_eq!(w.after.save_pdf("m").await, Ok(false));
    assert!(w.printer.printed.lock().unwrap().is_empty(), "nothing is made for nobody");
    let w = world_with(desktop(Some(dir.join("gone").join("a.pdf"))), reminders(), Some(b"%PDF"));
    assert!(w.after.save_pdf("m").await.unwrap_err().starts_with("The PDF could not be saved."));
    let w = world_with(desktop(Some(dir.join("b.pdf"))), reminders(), None);
    assert!(w.after.save_pdf("m").await.unwrap_err().starts_with("The PDF could not be made."));
    assert!(!dir.join("b.pdf").exists());
}

#[tokio::test]
async fn a_practice_and_a_meeting_without_a_report_have_none_of_it() {
    let main = TestServer::start(vec![Reply::Text(MAIL)]);
    let w = world();
    w.set("ownKey", &main);
    w.after.meetings.save(Meeting { kind: Some("practice".into()), ..meeting("practice") }, false);
    w.after.meetings.save(Meeting { summary: None, ..meeting("no report") }, false);
    for id in ["practice", "no report", "gone"] {
        assert!(w.after.save_pdf(id).await.is_err());
        assert!(w.after.write_mail(id).await.is_err());
        assert!(w.after.open_mail(id, "a", "b").await.is_err());
        assert!(w.after.add_reminders(id, &tasks(&[0])).await.is_err());
    }
    assert!(w.desktop.done().is_empty() && w.reminders.titles().is_empty() && main.requests().is_empty());
}

#[test]
fn reminders_are_a_feature_only_where_there_are_some() {
    assert_eq!(world().after.features(), ["pdf", "mail", "reminders"]);
    assert_eq!(world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::Refused), None).after.features(), ["pdf", "mail", "reminders"], "the button says where to allow it");
    assert_eq!(world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::Absent), None).after.features(), ["pdf", "mail"]);
}

/// The word PEKMEZ is in the report, its tasks, the draft and the name of the file, and the log has it nowhere.
#[tokio::test]
async fn the_log_holds_no_word_of_a_report_a_mail_or_a_file() {
    let main = TestServer::start(vec![Reply::Text("SUBJECT: PEKMEZ\nMAIL: PEKMEZ geliyor"), Reply::EchoAll(400), Reply::Text("")]);
    let dir = crate::test_dir::test_dir("after-log");
    std::fs::create_dir_all(&dir).unwrap();
    let w = world_with(MadeUpDesktop { place: Some(dir.join("PEKMEZ.pdf")), ..Default::default() }, MadeUpReminders::with(Access::NotAsked), Some(b"%PDF"));
    w.set("ownKey", &main);
    w.change(|m| {
        m.title = "PEKMEZ".into();
        m.summary.as_mut().unwrap()["actionItems"] = json!(["You: PEKMEZ al", "Ayşe: PEKMEZ satar", "PEKMEZ"]);
        m.summary.as_mut().unwrap()["overview"] = json!("Konumuz PEKMEZ ve onun fiyatı, bir de kavanozların nereden alınacağı.");
    });
    let failed = |channel: &str, error: String| crate::log_failure(channel, &error);
    w.after.save_pdf("m").await.unwrap();
    std::fs::remove_file(dir.join("PEKMEZ.pdf")).unwrap();
    std::fs::create_dir(dir.join("PEKMEZ.pdf")).unwrap(); // held by something
    failed("after:pdf", w.after.save_pdf("m").await.unwrap_err());
    let draft = w.after.write_mail("m").await.unwrap();
    assert_eq!(draft["subject"], "PEKMEZ");
    failed("after:mail", w.after.write_mail("m").await.unwrap_err());
    failed("after:mail", w.after.write_mail("m").await.unwrap_err());
    for times in [1, 200, 2000] {
        w.after.open_mail("m", "PEKMEZ", &"PEKMEZ geliyor ".repeat(times)).await.unwrap();
    }
    let tasks = ["You: PEKMEZ al", "Ayşe: PEKMEZ satar", "PEKMEZ"].map(String::from);
    w.after.add_reminders("m", &tasks[..2]).await.unwrap();
    *w.reminders.fails.lock().unwrap() = true;
    failed("after:reminders", w.after.add_reminders("m", &tasks[2..]).await.unwrap_err());
    failed("after:reminders", w.after.add_reminders("m", &["PEKMEZ iç".into()]).await.unwrap_err());

    let lines = crate::logger::lines();
    for (scope, about) in [("[pdf]", "saved, 4 bytes"), ("[pdf]", "could not be saved"), ("[mail]", "a draft of"), ("[mail]", "no draft: HTTP 400"), ("[mail]", "wrote no text"), ("[mail]", "whole=true may be cut=false"), ("[mail]", "whole=true may be cut=true copied=true"), ("[mail]", "whole=false may be cut=false copied=true"), ("[reminders]", "2 task(s) added"), ("[ipc]", "after:reminders")] {
        assert!(lines.iter().any(|l| l.contains(scope) && l.contains(about)), "nothing was logged about {scope} {about}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.to_lowercase().contains("pekmez")).collect();
    assert!(told.is_empty(), "{told:#?}");
}
