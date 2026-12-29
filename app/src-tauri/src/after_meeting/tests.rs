use super::*;
use crate::desktop::tests::MadeUp as MadeUpDesktop;
use crate::llm::Llm;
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
    let after = AfterMeeting { meetings, settings, reports, desktop: desktop.clone(), printer: printer.clone(), reminders: reminders.clone(), adding: Default::default() };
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
        text_file: Some(TextFile { path: "/Users/x/Documents/DÖKÜM.txt".into(), print: String::new() }),
        people: vec![Person { speaker: 0, name: Some("Ayşe Yılmaz".into()), confirmed: false, person_id: None }],
        reported: Some(Reported { names: vec!["Ayşe Yılmaz".into()], print: String::new() }),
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
    assert_eq!(draft, json!({ "subject": "Bütçe kararı", "body": "Merhaba,\n\nBütçe onaylandı.\n\nSaygılarımla,\nCihan Cengiz", "to": [], "guesses": ["Ayşe Yılmaz"] }));
    let request = main.requests().remove(0);
    for text in ["Yeni yılın bütçesi konuşuldu.", "Bütçe onaylandı", "You: teklifi gönder", "Cihan Cengiz", "Respond in Turkish"] {
        assert!(request.contains(text), "{text}: {request}");
    }
    for text in ["DÖKÜM", "KAYNAKSIZ", "@"] {
        assert!(!request.contains(text), "{text}: {request}");
    }
    assert!(w.desktop.done().is_empty(), "writing a draft opens nothing");

    // A name that the user has confirmed is no guess any more.
    w.change(|m| m.people[0].confirmed = true);
    assert_eq!(w.after.write_mail("m").await.unwrap()["guesses"], json!([]));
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

#[test]
fn a_mail_is_handed_over_whole_or_with_its_text_on_the_clipboard() {
    let w = world();
    assert_eq!(w.after.open_mail("m", "Bütçe", "Merhaba"), Ok(false));
    assert_eq!(w.desktop.done(), ["open mailto:?subject=B%C3%BCt%C3%A7e&body=Merhaba"], "the clipboard of the user stays");
    let long = "Merhaba, uzun bir metin.\n".repeat(100);
    assert_eq!(w.after.open_mail("m", "Bütçe", &long), Ok(true));
    assert_eq!(w.desktop.done(), [format!("copy {long}"), "open mailto:?subject=B%C3%BCt%C3%A7e".into()], "first the clipboard");

    // The guests, once a meeting has any.
    let draft = |body: &str| Draft { subject: "Bütçe".into(), body: body.into(), to: vec!["ayse@example.com".into(), "mehmet@example.com".into()] };
    for body in ["Merhaba", &long] {
        w.after.open(&draft(body)).unwrap();
        assert!(w.desktop.done().pop().unwrap().starts_with("open mailto:ayse@example.com,mehmet@example.com?subject="));
    }
}

#[test]
fn a_text_that_could_not_be_copied_opens_no_empty_mail() {
    let w = world_with(MadeUpDesktop { is_broken: true, ..Default::default() }, MadeUpReminders::with(Access::Connected), None);
    assert!(w.after.open_mail("m", "Bütçe", "Merhaba").unwrap_err().contains("mail program could not be opened"));
    w.desktop.done();
    let long = "a".repeat(2000);
    assert!(w.after.open_mail("m", "Bütçe", &long).unwrap_err().contains("could not be copied"));
    assert_eq!(w.desktop.done(), [format!("copy {long}")]);
}

#[tokio::test]
async fn tasks_are_added_once_and_marked() {
    let w = world_with(MadeUpDesktop::default(), MadeUpReminders::with(Access::NotAsked), None);
    // Two presses, the second one while macOS still asks.
    let (first, second) = tokio::join!(w.after.add_reminders("m", &[0, 2, 7]), w.after.add_reminders("m", &[0, 1]));
    assert_eq!((first, second), (Ok(2), Ok(1)));
    assert_eq!(w.reminders.titles(), ["teklifi gönder", "sunumu güncelle", "Ayşe: sözleşmeyi hazırlar"]);
    let (list, one) = w.reminders.added.lock().unwrap()[0].clone();
    assert!(list == "new 1" && one.note.starts_with("Bütçe görüşmesi\nDecember 29, 2026 at "), "{list} {one:?}");
    assert_eq!((w.reminded(), w.reminders.asked.load(SeqCst)), (vec![0, 1, 2], 1));
    assert_eq!(w.after.add_reminders("m", &[0, 1, 2]).await, Ok(0));
    assert_eq!(w.reminders.titles().len(), 3);
}

#[tokio::test]
async fn what_was_not_added_is_not_marked() {
    let w = world_with(MadeUpDesktop::default(), MadeUpReminders { says: Some(Access::Refused), ..MadeUpReminders::with(Access::NotAsked) }, None);
    assert!(w.after.add_reminders("m", &[0]).await.unwrap_err().contains("Privacy & Security → Reminders"));
    *w.reminders.access.lock().unwrap() = Access::Connected;
    *w.reminders.fails.lock().unwrap() = true;
    assert!(w.after.add_reminders("m", &[0]).await.is_err());
    assert!(w.reminded().is_empty());
    *w.reminders.fails.lock().unwrap() = false;
    assert_eq!(w.after.add_reminders("m", &[0]).await, Ok(1));
}

#[tokio::test]
async fn the_marks_follow_a_report_that_is_written_again() {
    const AGAIN: &str = "**TITLE:**\nBütçe\n\n**ACTION ITEMS:**\n- salonu ayırt [0]\n- You: teklifi gönder [0]\n- Mehmet: sunumu güncelle [0]";
    let main = TestServer::start(vec![Reply::Text(AGAIN)]);
    let w = world();
    w.set("ownKey", &main);
    w.after.add_reminders("m", &[0, 2]).await.unwrap();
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
    let (added, ()) = tokio::join!(w.after.add_reminders("m", &[0]), write);
    assert_eq!((added, w.reminded()), (Ok(1), vec![2]));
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
        assert!(w.after.open_mail(id, "a", "b").is_err());
        assert!(w.after.add_reminders(id, &[0]).await.is_err());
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
    w.after.open_mail("m", "PEKMEZ", "PEKMEZ geliyor").unwrap();
    w.after.open_mail("m", "PEKMEZ", &"PEKMEZ geliyor ".repeat(200)).unwrap();
    w.after.add_reminders("m", &[0, 1]).await.unwrap();
    *w.reminders.fails.lock().unwrap() = true;
    failed("after:reminders", w.after.add_reminders("m", &[2]).await.unwrap_err());

    let lines = crate::logger::lines();
    for (scope, about) in [("[pdf]", "saved, 4 bytes"), ("[pdf]", "could not be saved"), ("[mail]", "a draft of"), ("[mail]", "no draft: HTTP 400"), ("[mail]", "wrote no text"), ("[mail]", "handed over, whole"), ("[mail]", "on the clipboard"), ("[reminders]", "2 task(s) added"), ("[ipc]", "after:reminders")] {
        assert!(lines.iter().any(|l| l.contains(scope) && l.contains(about)), "nothing was logged about {scope} {about}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.to_lowercase().contains("pekmez")).collect();
    assert!(told.is_empty(), "{told:#?}");
}
