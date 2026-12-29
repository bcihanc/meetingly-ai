//! A practice conversation: the app asks a question aloud, the user answers aloud and presses Next, and at the end one
//! request writes the feedback. One task walks through the questions. The page's buttons, the session and the
//! settings only cancel tokens that this task waits on, so a second press does nothing more than the first.
//! Events: "state" (PracticeState in shared/types.ts), "settled" (a practice is stored, or nothing of it is kept).

use crate::archive::has_report;
use crate::documents::{DocumentStore, ANSWER_CHARS};
use crate::events::Events;
use crate::fit::RESERVED_TOKENS;
use crate::i18n::t;
use crate::llm::{ai_ready, describe_relay_error, describe_without_quotes, no_endpoint_message, spoken_language, Chat, LlmError, Message, Task};
use crate::meeting_questions::cancelled;
use crate::meetings::{new_meeting_id, now_ms, Meeting, MeetingStore, PracticeAbout, Segment};
use crate::practice_text::{clean_question, feedback_request, parse_feedback, question_request, stored_meeting, summary_of, turns_of, Material, Turn, MAX_ABOUT_CHARS};
use crate::private_model::{without_thinking, PinnedModel, PrivateModelService};
use crate::reports::{Claim, Running};
use crate::session::RecordingSession;
use crate::settings::SettingsStore;
use crate::shared::{is_language, language};
use crate::speech_out::Voice;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tauri::async_runtime::JoinHandle;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_QUESTIONS: u8 = 8;

pub struct PracticeDeps {
    pub session: Arc<RecordingSession>,
    /// The main endpoint: for a practice that is not private.
    pub llm: Arc<dyn Chat>,
    pub private: Arc<PrivateModelService>,
    pub meetings: Arc<MeetingStore>,
    pub settings: Arc<SettingsStore>,
    pub documents: Arc<DocumentStore>,
    pub voice: Arc<dyn Voice>,
    /// Hands on the captured sound that is still on its way to the session.
    pub hand_on_sound: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PracticeInput {
    pub who: String,
    pub topic: String,
    pub questions: u8,
    /// The background notes of the active prompt and the documents.
    pub use_documents: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// An answer is complete when nothing came in for this long after Next, and at the latest after `settle`.
    quiet: Duration,
    settle: Duration,
    /// The room still echoes for a moment when the voice has ended.
    after_voice: Duration,
    /// Quitting waits this long at most.
    stop: Duration,
}

const TIMING: Timing = Timing { quiet: Duration::from_millis(600), settle: Duration::from_secs(4), after_voice: Duration::from_millis(400), stop: Duration::from_secs(3) };

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Idle,
    Preparing,
    Speaking,
    Answering,
    Feedback,
    Error,
}

/// What the page shows.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct View {
    phase: Phase,
    n: usize,
    total: usize,
    question: String,
    voice: bool,
    meeting_id: Option<String>,
    error: Option<String>,
}

impl Default for View {
    fn default() -> View {
        View { phase: Phase::Idle, n: 0, total: 0, question: String::new(), voice: true, meeting_id: None, error: None }
    }
}

struct Run {
    about: PracticeAbout,
    total: usize,
    /// The practice is given up, or done: whatever still runs for it stops.
    over: CancellationToken,
    /// No more questions; the feedback comes next. Also cancelled by `over`.
    end: CancellationToken,
    facts: Mutex<Facts>,
}

/// What its task goes by, also when the page has already let go of the practice.
#[derive(Default)]
struct Facts {
    /// Its id in the archive, and when it began to record.
    id: String,
    started: f64,
    /// The questions so far. The answer to the last one can still grow.
    turns: Vec<Turn>,
    /// Where the newest answer begins in what the session has heard.
    from: usize,
    /// Set as soon as the practice is private, and then kept: its model, or why there is none.
    private: Option<Result<Arc<PinnedModel>, String>>,
    /// Cancelled when the practice turns private: stops the question request that is with the main model.
    main_request: CancellationToken,
    /// It ended before Next on the last question, so an unanswered last question does not count.
    cut_short: bool,
    /// Why it ended, when it was not the user.
    why: Option<String>,
    /// It was given up when the conversation was over already, or because the app quits: it is stored all the same.
    keep: bool,
    /// All that the session has heard, copied when the practice was left: the session does not keep that for long.
    heard: Option<Vec<Segment>>,
}

impl Run {
    fn facts(&self) -> MutexGuard<'_, Facts> {
        self.facts.lock().unwrap()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// The practice before this one may still hold the session.
    Waiting,
    /// The speech engine is not ready yet.
    Starting,
    Recording,
    /// The session has ended, or is about to, and does not matter to this practice any more.
    Recorded,
}

/// The practice that is running.
struct Current {
    run: Arc<Run>,
    stage: Stage,
    /// The session has been seen with this practice. When it is then seen without it, it was ended from outside.
    begun: bool,
    /// What Next cancels: it stops the voice, ends the answer or repeats the request that failed.
    step: CancellationToken,
}

impl Current {
    /// What happens to the session happens to this practice.
    fn holds_session(&self) -> bool {
        matches!(self.stage, Stage::Starting | Stage::Recording)
    }
}

#[derive(Default)]
struct State {
    view: View,
    current: Option<Current>,
    /// The newest practice's task. The next one waits for its end, so that only one of them holds the session.
    task: Option<JoinHandle<()>>,
    /// The practice that records, or has recorded, until it is stored or nothing of it is to be kept.
    unstored: Option<Arc<Run>>,
}

/// Who gets a request, and how many tokens it may have.
struct Model {
    chat: Arc<dyn Chat>,
    budget: usize,
}

impl Model {
    fn private(pinned: Arc<PinnedModel>) -> Model {
        Model { budget: (pinned.context_tokens() as usize).saturating_sub(RESERVED_TOKENS), chat: pinned }
    }

    /// The reply without the model's thinking. The main endpoint can be a local model too.
    async fn ask(&self, request: Vec<Message>, task: Task) -> Result<String, LlmError> {
        self.chat.chat(request, None, task, None).await.map(|reply| without_thinking(reply).text)
    }
}

pub struct PracticeService {
    deps: PracticeDeps,
    timing: Timing,
    state: Mutex<State>,
    /// The stored practices whose feedback is being written.
    running: Running,
    /// Held by `stop` until its practice is stored: Quit and a log out can come together, and both wait.
    stopping: tokio::sync::Mutex<()>,
    me: Weak<PracticeService>,
    pub events: Events,
}

fn nothing_said() -> String {
    t("Nothing was said, so nothing was saved.")
}

impl PracticeService {
    pub fn new(deps: PracticeDeps) -> Arc<Self> {
        Self::with_timing(deps, TIMING)
    }

    pub(crate) fn with_timing(deps: PracticeDeps, timing: Timing) -> Arc<Self> {
        let service = Arc::new_cyclic(|me| PracticeService {
            deps,
            timing,
            state: Default::default(),
            running: Default::default(),
            stopping: Default::default(),
            me: me.clone(),
            events: Default::default(),
        });
        let me = service.me.clone();
        service.deps.session.events.on("state", move |_| {
            if let Some(me) = me.upgrade() {
                me.session_changed();
            }
        });
        let me = service.me.clone();
        service.deps.settings.on_change(move |settings, _| {
            if let Some(me) = me.upgrade().filter(|_| settings.keep_meetings_local) {
                me.kept_local();
            }
        });
        service
    }

    pub fn state(&self) -> Value {
        json!(self.state.lock().unwrap().view)
    }

    fn emit_state(&self) {
        self.events.emit("state", &self.state());
    }

    /// Starts a practice and returns when it records. The questions follow in the background.
    pub async fn start(&self, input: PracticeInput) -> Result<(), String> {
        let cut = |text: &str| text.trim().chars().take(MAX_ABOUT_CHARS).collect::<String>();
        let about = PracticeAbout { who: cut(&input.who), topic: cut(&input.topic), use_documents: input.use_documents };
        if about.topic.is_empty() {
            return Err(t("Say what the conversation is about first."));
        }
        let busy = || t("Finish the current practice first.");
        if self.state.lock().unwrap().current.is_some() {
            return Err(busy());
        }
        let settings = self.deps.settings.get();
        let private = if settings.keep_meetings_local {
            Some(Ok(self.deps.private.pin()?))
        } else if ai_ready(&settings) {
            None
        } else {
            return Err(no_endpoint_message());
        };
        let me = self.me.upgrade().ok_or_else(cancelled)?;
        let over = CancellationToken::new();
        let facts = Mutex::new(Facts { private, ..Default::default() });
        let run = Arc::new(Run { about, total: input.questions.clamp(1, MAX_QUESTIONS) as usize, end: over.child_token(), over, facts });
        let (begun, has_begun) = oneshot::channel();
        {
            let mut st = self.state.lock().unwrap();
            if st.current.is_some() {
                return Err(busy());
            }
            st.view = View { phase: Phase::Preparing, n: 1, total: run.total, ..Default::default() };
            st.current = Some(Current { run: run.clone(), stage: Stage::Waiting, begun: false, step: run.end.child_token() });
            let before = st.task.take();
            st.task = Some(tauri::async_runtime::spawn(me.practise(run, before, begun)));
        }
        self.emit_state();
        has_begun.await.unwrap_or_else(|_| Err(cancelled()))
    }

    /// Ends the answer, stops the voice, or repeats the request that failed.
    pub fn next(&self) {
        let st = self.state.lock().unwrap();
        if let Some(current) = st.current.as_ref().filter(|_| matches!(st.view.phase, Phase::Speaking | Phase::Answering | Phase::Error)) {
            current.step.cancel();
        }
    }

    /// "End now": goes on to the feedback with the questions answered so far.
    pub fn finish(&self) {
        let (run, left) = {
            let st = self.state.lock().unwrap();
            let Some(current) = &st.current else { return };
            let left = match current.stage {
                Stage::Waiting | Stage::Starting => Some(View { error: Some(nothing_said()), ..Default::default() }),
                // Its feedback has failed, and the user leaves it at that.
                Stage::Recorded if st.view.phase == Phase::Error => Some(View { meeting_id: st.view.meeting_id.clone(), ..Default::default() }),
                Stage::Recording | Stage::Recorded => None,
            };
            (current.run.clone(), left)
        };
        match left {
            Some(view) => self.close(&run, view),
            None => self.end(&run, None),
        }
    }

    /// Ends the practice without saving it. Once its phase is "feedback" the conversation is over, and it is kept.
    pub fn cancel(&self) {
        self.leave(false);
    }

    /// `keep`: the answers so far are stored, whatever the phase is.
    fn leave(&self, keep: bool) {
        let (run, finished, records) = {
            let st = self.state.lock().unwrap();
            let Some(current) = &st.current else { return };
            (current.run.clone(), st.view.phase == Phase::Feedback, current.stage == Stage::Recording)
        };
        if records && (finished || keep) {
            // Now, because the X may follow at once.
            self.deps.session.take_last_words_of_practice();
            self.keep_words(&run);
        }
        if keep {
            let mut facts = run.facts();
            facts.keep = true;
            facts.cut_short |= !finished;
        }
        self.close(&run, View::default());
    }

    /// Copies what the session has heard, before the X clears it. The first copy counts: a later look can find nothing.
    fn keep_words(&self, run: &Run) {
        let heard = self.deps.session.practised_from(0);
        run.facts().heard.get_or_insert(heard);
    }

    /// The app quits: ends the practice, and stores the answers so far without feedback. Waits until that is done, the
    /// voice is silent and the session has ended.
    pub async fn stop(&self) {
        let _alone = self.stopping.lock().await;
        self.leave(true);
        let task = self.state.lock().unwrap().task.take();
        if let Some(task) = task {
            let _ = tokio::time::timeout(self.timing.stop, task).await;
        }
    }

    /// The practice so far as it would be stored if it ended now. None when nobody has answered yet, and as soon as it is
    /// stored or nothing of it is to be kept.
    pub fn draft(&self) -> Option<Meeting> {
        let run = self.state.lock().unwrap().unstored.clone()?;
        let (mut turns, from) = {
            let facts = run.facts();
            (facts.turns.clone(), facts.from)
        };
        if let Some(last) = turns.last_mut() {
            last.answer = self.heard(&run, from);
        }
        if turns.last().is_some_and(|turn| turn.answer.is_empty()) {
            turns.pop();
        }
        turns.iter().any(|turn| !turn.answer.is_empty()).then(|| self.meeting(&run, &turns))
    }

    fn meeting(&self, run: &Run, turns: &[Turn]) -> Meeting {
        let facts = run.facts();
        Meeting { id: facts.id.clone(), ..stored_meeting(&run.about, turns, facts.started, now_ms(), self.deps.settings.get().audio_language, facts.private.is_some()) }
    }

    /// There is nothing left to store of the practice that has recorded last.
    fn settled(&self) {
        self.state.lock().unwrap().unstored = None;
        self.events.emit("settled", &Value::Null);
    }

    /// The page could not open the microphone. Does nothing when no practice listens.
    pub fn microphone_failed(&self, why: &str) {
        if let Some(run) = self.current_run() {
            self.end(&run, Some(why.into()));
        }
    }

    fn current_run(&self) -> Option<Arc<Run>> {
        self.state.lock().unwrap().current.as_ref().map(|c| c.run.clone())
    }

    /// Reads or changes the state of this practice. None when it is over.
    fn with<R>(&self, run: &Run, f: impl FnOnce(&mut Current, &mut View) -> R) -> Option<R> {
        let mut st = self.state.lock().unwrap();
        let State { view, current, .. } = &mut *st;
        let current = current.as_mut().filter(|c| std::ptr::eq(&*c.run, run))?;
        Some(f(current, view))
    }

    /// The practice is over and leaves this view. While the page says "feedback", its task still stores it.
    fn close(&self, run: &Run, view: View) {
        {
            let mut st = self.state.lock().unwrap();
            if !st.current.as_ref().is_some_and(|c| std::ptr::eq(&*c.run, run)) {
                return;
            }
            run.facts().keep |= st.view.phase == Phase::Feedback;
            st.current = None;
            st.view = view;
            run.over.cancel();
        }
        self.emit_state();
    }

    /// No more questions. `why` is given when it was not the user.
    fn end(&self, run: &Run, why: Option<String>) {
        let ended = self.with(run, |current, view| {
            if !current.holds_session() || run.end.is_cancelled() {
                return false;
            }
            let mut facts = run.facts();
            facts.cut_short = true;
            facts.why = why.clone();
            run.end.cancel();
            view.phase = Phase::Feedback;
            view.error = why;
            true
        });
        if ended == Some(true) {
            self.emit_state();
        }
    }

    /// Goes to the next phase, and returns the token that Next cancels in it. None when the practice is over and, while
    /// it records, when no more questions are to come.
    fn enter(&self, run: &Run, change: impl FnOnce(&mut View)) -> Option<CancellationToken> {
        let step = self.with(run, |current, view| {
            let until = if current.stage == Stage::Recorded { &run.over } else { &run.end };
            if until.is_cancelled() {
                return None;
            }
            change(view);
            current.step = until.child_token();
            Some(current.step.clone())
        })??;
        self.emit_state();
        Some(step)
    }

    /// The X in the toolbar and Finish end the session without a word to this service, and the session pauses itself
    /// when the speech engine is lost for good.
    fn session_changed(&self) {
        let session = &self.deps.session;
        let status = session.status();
        let live = status != "idle" && session.is_practice();
        let (run, gone) = {
            let mut st = self.state.lock().unwrap();
            let Some(current) = st.current.as_mut().filter(|c| c.holds_session()) else { return };
            current.begun |= live;
            (current.run.clone(), current.begun && !live)
        };
        if gone {
            self.keep_words(&run);
            self.close(&run, View::default());
        } else if live && status == "paused" {
            self.end(&run, session.state()["notice"].as_str().map(String::from));
        }
    }

    /// "Keep meetings on this computer" is on. Before the session records, the first question request looks at it.
    fn kept_local(&self) {
        let run = self.state.lock().unwrap().current.as_ref().filter(|c| c.stage == Stage::Recording).map(|c| c.run.clone());
        if let Some(run) = run {
            self.pin_if_private(&run);
        }
    }

    /// Gives a practice that has turned private its model, for good, and stops the request that is still with the main
    /// one. Without a private model the practice ends.
    fn pin_if_private(&self, run: &Run) {
        let session = &self.deps.session;
        // The setting too, because the session hears of a change a moment later.
        let private = self.deps.settings.get().keep_meetings_local || (session.is_practice() && session.is_private());
        if !private || run.facts().private.is_some() {
            return;
        }
        let pinned = self.deps.private.pin();
        let why = pinned.as_ref().err().cloned();
        {
            let mut facts = run.facts();
            if facts.private.is_some() {
                return;
            }
            facts.private = Some(pinned);
            facts.main_request.cancel();
        }
        if why.is_some() {
            self.end(run, why);
        }
    }

    /// One practice from its start to its feedback.
    async fn practise(self: Arc<Self>, run: Arc<Run>, before: Option<JoinHandle<()>>, begun: oneshot::Sender<Result<(), String>>) {
        if let Some(before) = before {
            let _ = before.await;
        }
        if run.over.is_cancelled() {
            // Given up before its turn: no session begins for it.
            let _ = begun.send(Err(cancelled()));
            return;
        }
        self.with(&run, |current, _| current.stage = Stage::Starting);
        {
            let mut facts = run.facts();
            facts.started = now_ms();
            facts.id = new_meeting_id(facts.started);
        }
        let result = self.begin(&run).await;
        let records = result.is_ok();
        if records {
            self.state.lock().unwrap().unstored = Some(run.clone());
        } else {
            self.close(&run, View::default());
        }
        let _ = begun.send(result);
        if records {
            self.converse(&run).await;
        }
        let ends_here = self.with(&run, |current, _| {
            let runs = self.deps.session.running_practice().is_some();
            if runs {
                current.stage = Stage::Recorded;
            }
            runs
        });
        if ends_here == Some(false) {
            // The X or Finish has ended the session, and this service is told in a moment.
            self.close(&run, View::default());
        }
        let keep = ends_here == Some(true) || run.facts().keep;
        // Only this task ends the session, and the next practice waits for it, so this cannot end another one.
        self.deps.session.end_practice();
        if keep {
            self.conclude(&run).await;
        }
        self.settled();
    }

    async fn begin(&self, run: &Run) -> Result<(), String> {
        let session = self.deps.session.clone();
        let mut starting = Box::pin(async move { session.start_practice().await });
        tokio::select! {
            biased;
            result = &mut starting => result?,
            _ = run.over.cancelled() => {
                // The session has begun, since it was polled first. The engine may take long to report: whatever it
                // says closes it.
                tauri::async_runtime::spawn(starting);
                return Err(cancelled());
            }
        }
        self.deps.session.set_muted(true);
        self.with(run, |current, _| current.stage = Stage::Recording).ok_or_else(cancelled)
    }

    /// Asks the questions one after the other, until the last answer or an earlier end.
    async fn converse(&self, run: &Run) {
        for n in 1..=run.total {
            let turns = run.facts().turns.clone();
            let question = self.question(run, n, &turns).await;
            if question.is_none() {
                self.deps.session.take_last_words_of_practice();
            }
            if n > 1 {
                // With what the engine handed on late. The microphone has been shut since Next.
                self.take_answer(run);
            }
            let Some(question) = question else { break };
            let asked_at = now_ms();
            let voice = self.speak(run, &question).await;
            {
                let from = self.deps.session.segment_count();
                let mut facts = run.facts();
                facts.from = from;
                facts.turns.push(Turn { question, asked_at, answer: vec![] });
            }
            let listened = self.listen(run, n, voice).await;
            if n == run.total || run.end.is_cancelled() {
                // No answer follows. The engine may still be in the middle of a sentence.
                self.deps.session.take_last_words_of_practice();
            }
            if listened {
                self.take_answer(run);
            }
            if run.end.is_cancelled() {
                break;
            }
        }
    }

    /// What was said since the last question is its answer.
    fn take_answer(&self, run: &Run) {
        let from = run.facts().from;
        let answer = self.heard(run, from);
        if let Some(last) = run.facts().turns.last_mut() {
            last.answer = answer;
        }
    }

    /// What the user has said from there on. Sound from the computer itself is not theirs.
    fn heard(&self, run: &Run, from: usize) -> Vec<Segment> {
        // Read before the look at the copy, because the copy is there before the session forgets.
        let heard = self.deps.session.practised_from(from);
        let all = run.facts().heard.as_ref().map(|heard| heard.get(from..).unwrap_or_default().to_vec()).unwrap_or(heard);
        let said = all.into_iter().filter(|s| s.channel.as_deref() != Some("them") && !s.text.trim().is_empty());
        said.map(|s| Segment { channel: Some("you".into()), speaker: None, ..s }).collect()
    }

    /// Gets question `n` from the model, and again after an error when Next asks for it. None when no question is to
    /// come any more.
    async fn question(&self, run: &Run, n: usize, turns: &[Turn]) -> Option<String> {
        let turns: Vec<(String, String)> = turns.iter().map(Turn::pair).collect();
        loop {
            self.enter(run, |view| *view = View { phase: Phase::Preparing, n, total: run.total, ..Default::default() })?;
            let why = match self.request_question(run, n, &turns).await? {
                Ok(reply) => match clean_question(&reply) {
                    Some(question) => return Some(question),
                    None => {
                        crate::warn!("practice", "question {n} failed: there is none in the {} characters of the reply", reply.chars().count());
                        t("The model gave no question. Try again, or use another model.")
                    }
                },
                Err(e) => {
                    crate::warn!("practice", "question {n} failed: {}", e.for_log());
                    describe_relay_error(&e)
                }
            };
            let again = self.enter(run, |view| {
                view.phase = Phase::Error;
                view.error = Some(why);
            })?;
            again.cancelled().await;
        }
    }

    async fn request_question(&self, run: &Run, n: usize, turns: &[(String, String)]) -> Option<Result<String, LlmError>> {
        loop {
            // Made before the look at the switch: when the switch is turned on after that look, this is cancelled.
            let turned_private = CancellationToken::new();
            run.facts().main_request = turned_private.clone();
            self.pin_if_private(run);
            let private = run.facts().private.clone();
            let model = match private {
                Some(pinned) => Model::private(pinned.ok()?),
                None => self.main_model(),
            };
            let language = spoken_language(&self.deps.settings, Some(&self.deps.settings.get().audio_language));
            let background = self.background(&run.about, model.budget);
            let request = question_request(&Material { about: &run.about, background: &background, turns }, n, run.total, &language, model.budget);
            tokio::select! {
                biased;
                _ = run.end.cancelled() => return None,
                _ = turned_private.cancelled() => continue,
                reply = model.ask(request, Task::Answer) => return Some(reply),
            }
        }
    }

    /// Reads the question aloud, and waits until the last sound of it is gone. False when it could not be read.
    async fn speak(&self, run: &Run, question: &str) -> bool {
        let shown = self.enter(run, |view| {
            view.phase = Phase::Speaking;
            view.question = question.into();
        });
        let Some(stop) = shown else { return true };
        let language = self.deps.settings.get().audio_language;
        if !self.deps.voice.speak(question, &language, stop.clone()).await && !stop.is_cancelled() {
            return false;
        }
        tokio::select! {
            _ = run.end.cancelled() => {}
            _ = tokio::time::sleep(self.timing.after_voice) => {}
        }
        true
    }

    /// Opens the microphone until Next, or until the end, and waits for the last words. False when the practice had
    /// ended before.
    async fn listen(&self, run: &Run, n: usize, voice: bool) -> bool {
        // Before it is shown, so that the first word is not lost.
        self.deps.session.set_muted(false);
        let shown = self.enter(run, |view| {
            view.phase = Phase::Answering;
            view.voice = voice;
        });
        let Some(next) = shown else {
            self.deps.session.set_muted(true);
            return false;
        };
        next.cancelled().await;
        if !run.over.is_cancelled() {
            (self.deps.hand_on_sound)().await;
        }
        self.deps.session.set_muted(true);
        // Shown at once, because the last words can take a while.
        self.enter(run, |view| {
            if n == run.total {
                view.phase = Phase::Feedback;
            } else {
                *view = View { phase: Phase::Preparing, n: n + 1, total: run.total, ..Default::default() };
            }
        });
        // When no question follows, the engine need not listen any more, and can finish the last sentence at once.
        let last = n == run.total || run.end.is_cancelled();
        let (session, quiet, max) = (&self.deps.session, self.timing.quiet, self.timing.settle);
        tokio::select! {
            _ = run.over.cancelled() => {}
            _ = async { if last { session.settle_for_good(quiet, max).await } else { session.settle(quiet, max).await } } => {}
        }
        true
    }

    /// Stores the conversation, and then gets its feedback, unless the user has left it.
    async fn conclude(&self, run: &Run) {
        // The switch may have been turned on since the last request.
        self.pin_if_private(run);
        let (private, why, cut_short, mut turns) = {
            let facts = run.facts();
            (facts.private.clone(), facts.why.clone(), facts.cut_short, facts.turns.clone())
        };
        if cut_short && turns.last().is_some_and(|turn| turn.answer.is_empty()) {
            turns.pop();
        }
        let refused = private.as_ref().and_then(|pinned| pinned.as_ref().err().cloned());
        let why = refused.clone().or(why);
        if turns.iter().all(|turn| turn.answer.is_empty()) {
            return self.close(run, View { error: why.or_else(|| Some(nothing_said())), ..Default::default() });
        }

        let mut meeting = self.meeting(run, &turns);
        let id = meeting.id.clone();
        let left = run.over.is_cancelled();
        if left || refused.is_some() {
            meeting.status = "failed".into();
            meeting.report_error = refused.clone();
        }
        self.deps.meetings.save(meeting, false);
        self.settled();
        if !left && refused.is_none() {
            let model = private.and_then(Result::ok).map_or_else(|| self.main_model(), Model::private);
            // Unless the Meetings tab has it written meanwhile: then the meeting itself shows how that goes.
            while let Some(claim) = self.running.claim(&id).filter(|_| !self.has_feedback(&id)) {
                let Err(failed) = self.write(&claim, &model, &run.over).await else { break };
                drop(claim);
                let shown = self.enter(run, |view| {
                    view.phase = Phase::Error;
                    view.meeting_id = Some(id.clone());
                    view.error = Some(failed);
                });
                let Some(again) = shown else { return };
                again.cancelled().await;
                let shown = self.enter(run, |view| {
                    view.phase = Phase::Feedback;
                    view.meeting_id = None;
                    view.error = why.clone();
                });
                if shown.is_none() {
                    return;
                }
            }
        }
        self.close(run, View { meeting_id: Some(id), error: why, ..Default::default() });
    }

    /// While it is held, no feedback on this practice is written. None when it is.
    pub(crate) fn claim(&self, id: &str) -> Option<Claim> {
        self.running.claim(id)
    }

    fn has_feedback(&self, id: &str) -> bool {
        self.deps.meetings.read(|all| all.iter().any(|m| m.id == id && has_report(m)))
    }

    fn main_model(&self) -> Model {
        Model { chat: self.deps.llm.clone(), budget: usize::MAX }
    }

    /// What the user's notes and documents hold on the subject, when the practice may use them.
    fn background(&self, about: &PracticeAbout, budget: usize) -> String {
        if !about.use_documents {
            return String::new();
        }
        let notes = self.deps.settings.active_prompt().notes.unwrap_or_default();
        // The background gets a third of the budget, at three characters for a token: so in a small one the best
        // passages go along, and not all of them cut short.
        let documents = self.deps.documents.for_question(&format!("{} {}", about.who, about.topic), budget.min(ANSWER_CHARS), &self.deps.settings.get().output_language);
        format!("{notes}\n{documents}")
    }

    /// Writes the feedback of a stored practice, or tries again: starts it and returns. The page hears of the result
    /// through meetings:changed.
    pub fn write_feedback(&self, meeting_id: &str) -> Result<(), String> {
        let meeting = self.deps.meetings.get(meeting_id).filter(Meeting::is_practice).ok_or_else(|| t("This meeting could not be found."))?;
        let model = if meeting.is_local_only() {
            Model::private(self.deps.private.pin()?)
        } else if ai_ready(&self.deps.settings.get()) {
            self.main_model()
        } else {
            return Err(no_endpoint_message());
        };
        // Unless it is being written already.
        let Some(claim) = self.running.claim(meeting_id) else { return Ok(()) };
        let me = self.me.upgrade().ok_or_else(cancelled)?;
        tauri::async_runtime::spawn(async move { me.write(&claim, &model, &CancellationToken::new()).await });
        Ok(())
    }

    /// Writes the feedback of a stored practice from what is stored. When that fails, the practice keeps the reason, in
    /// words that quote nothing of it. When it is cancelled, there is no reason to keep. A feedback from before stays
    /// until there is a new one, and the practice then counts as finished.
    async fn write(&self, claim: &Claim, model: &Model, cancel: &CancellationToken) -> Result<(), String> {
        let (id, meetings) = (claim.id.as_str(), &self.deps.meetings);
        let begun = meetings.update(id, false, |m| {
            m.status = "processing".into();
            m.report_error = None;
        });
        let Some(meeting) = begun else { return Err(t("This meeting could not be found.")) };
        let failed = |why: Option<String>| {
            meetings.update(id, false, |m| {
                m.status = if has_report(m) { "completed" } else { "failed" }.into();
                m.report_error = why;
            });
        };
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                failed(None);
                return Err(cancelled());
            }
            result = self.feedback(&meeting, model) => result,
        };
        match result {
            Ok(summary) => {
                meetings.update(id, false, |m| {
                    m.status = "completed".into();
                    m.report_error = None;
                    m.summary = Some(summary);
                });
                Ok(())
            }
            Err(why) => {
                failed(Some(why.clone()));
                Err(why)
            }
        }
    }

    async fn feedback(&self, meeting: &Meeting, model: &Model) -> Result<Value, String> {
        let turns = turns_of(meeting);
        if turns.iter().all(|(_, answer)| answer.is_empty()) {
            return Err(t("This meeting has no transcript."));
        }
        let about = meeting.practice.clone().unwrap_or_else(|| PracticeAbout { topic: meeting.title.clone(), ..Default::default() });
        let code = self.deps.settings.get().output_language;
        let background = self.background(&about, model.budget);
        let material = Material { about: &about, background: &background, turns: &turns };
        // As it was stored: the setting may have changed since.
        let spoken = if is_language(&meeting.language) { &meeting.language } else { &code };
        let (request, shortened) = feedback_request(&material, language(&code), language(spoken), model.budget);
        let reply = model.ask(request, Task::Report).await.map_err(|e| {
            crate::error!("practice", "the feedback failed: {}", e.for_log());
            describe_without_quotes(&e)
        })?;
        summary_of(parse_feedback(&reply, &turns), shortened, &code)
            .ok_or_else(|| t("The model's answer was not feedback. Try again, or use another model."))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::llm::Llm;
    use crate::meetings::PracticeAbout;
    use crate::session::tests::{fake_sockets, keep_local, live_from, lose_for_good, said, until, FakeSocket, LastSocket};
    use crate::session::{CreateSocket, SessionDeps};
    use crate::settings::{Meta, Origin};
    use crate::test_server::{Reply, TestServer};
    use crate::transcription::TranscriptionSocket;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use tokio::sync::Semaphore;

    /// Speaks in no time. While `held` it goes on until it is released or cancelled.
    pub(crate) struct FakeVoice {
        exists: AtomicBool,
        held: AtomicBool,
        /// How long it goes on after it was cancelled, in ms.
        stops_after: AtomicU64,
        release: Semaphore,
        speaking: AtomicBool,
        /// (text, language)
        spoken: Mutex<Vec<(String, String)>>,
    }

    impl FakeVoice {
        pub(crate) fn new() -> Arc<FakeVoice> {
            Arc::new(FakeVoice {
                exists: AtomicBool::new(true),
                held: AtomicBool::new(false),
                stops_after: AtomicU64::new(0),
                release: Semaphore::new(0),
                speaking: AtomicBool::new(false),
                spoken: Mutex::default(),
            })
        }
    }

    #[async_trait::async_trait]
    impl Voice for FakeVoice {
        async fn speak(&self, text: &str, language: &str, cancel: CancellationToken) -> bool {
            self.spoken.lock().unwrap().push((text.into(), language.into()));
            if !self.held.load(Ordering::SeqCst) {
                return self.exists.load(Ordering::SeqCst);
            }
            self.speaking.store(true, Ordering::SeqCst);
            let ended = tokio::select! {
                biased;
                _ = cancel.cancelled() => false,
                released = self.release.acquire() => {
                    released.unwrap().forget();
                    true
                }
            };
            if !ended {
                tokio::time::sleep(Duration::from_millis(self.stops_after.load(Ordering::SeqCst))).await;
            }
            self.speaking.store(false, Ordering::SeqCst);
            ended
        }
    }

    pub(crate) const QUICK: Timing = Timing { quiet: Duration::from_millis(20), settle: Duration::from_millis(500), after_voice: Duration::from_millis(20), stop: Duration::from_millis(500) };

    struct Rehearsal {
        settings: Arc<SettingsStore>,
        meetings: Arc<MeetingStore>,
        documents: Arc<DocumentStore>,
        session: Arc<RecordingSession>,
        socket: LastSocket,
        voice: Arc<FakeVoice>,
        practice: Arc<PracticeService>,
        main: TestServer,
        private: TestServer,
        /// Every state that the page was told.
        states: Arc<Mutex<Vec<Value>>>,
        /// Sound that the capture has not handed on yet.
        in_mixer: Arc<Mutex<Vec<u8>>>,
        /// While a test holds this, the capture still works on the sound it was asked for.
        mixer_works: Arc<tokio::sync::Mutex<()>>,
    }

    const FEEDBACK: &str = "**WORKED:**\n- Clear\n\n**IMPROVE:**\n- Add numbers\n\n**ANSWER 1:**\nThe first one, better\n\n**ANSWER 2:**\nThe second one, better";
    const NOTHING_SAID: &str = "Nothing was said, so nothing was saved.";
    const NO_PRIVATE_MODEL: &str = "Set a private model in Settings first.";

    /// A saved own key and no private model.
    fn rehearsal(main: Vec<Reply>) -> Rehearsal {
        rehearsal_with(main, vec![Reply::Text("Unused?")], QUICK, None)
    }

    fn rehearsal_with(main: Vec<Reply>, private: Vec<Reply>, timing: Timing, create_socket: Option<CreateSocket>) -> Rehearsal {
        let dir = crate::test_dir::test_dir("practice");
        let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "1".into(), platform: "darwin".into(), locale: "en".into() }));
        let (main, private) = (TestServer::start(main), TestServer::start(private));
        settings.update(&json!({ "ownKey": { "baseUrl": main.url, "model": "m", "key": "" } }), Origin::Local);
        let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
        let documents = Arc::new(DocumentStore::new(dir.join("documents.json")));
        let socket = LastSocket::default();
        let session = RecordingSession::new(SessionDeps {
            settings: settings.clone(),
            meetings: meetings.clone(),
            asr_model: None,
            refine: None,
            cloud_transcription: Arc::new(|| false),
            on_storing: None,
            on_finished: None,
            on_discarded: None,
            on_started: None,
            on_sound: None,
            on_sound_end: None,
            names: None,
            create_socket: Some(create_socket.unwrap_or_else(|| fake_sockets(socket.clone()))),
        });
        let voice = FakeVoice::new();
        let (in_mixer, mixer_works) = (Arc::new(Mutex::new(vec![])), Arc::new(tokio::sync::Mutex::new(())));
        let (mixer, works, listener) = (in_mixer.clone(), mixer_works.clone(), session.clone());
        let deps = PracticeDeps {
            hand_on_sound: Arc::new(move || {
                let (sound, works, session) = (std::mem::take(&mut *mixer.lock().unwrap()), works.clone(), listener.clone());
                Box::pin(async move {
                    session.send_audio(&sound);
                    drop(works.lock().await);
                })
            }),
            session: session.clone(),
            llm: Arc::new(Llm::new(settings.clone())),
            private: PrivateModelService::new(settings.clone()),
            meetings: meetings.clone(),
            settings: settings.clone(),
            documents: documents.clone(),
            voice: voice.clone(),
        };
        let practice = PracticeService::with_timing(deps, timing);
        let states = Arc::new(Mutex::new(vec![]));
        let log = states.clone();
        practice.events.on("state", move |s| log.lock().unwrap().push(s.clone()));
        Rehearsal { settings, meetings, documents, session, socket, voice, practice, main, private, states, in_mixer, mixer_works }
    }

    fn input(topic: &str, questions: u8) -> PracticeInput {
        PracticeInput { who: "Ada".into(), topic: topic.into(), questions, use_documents: false }
    }

    impl Rehearsal {
        fn set_private_model(&self, server: &TestServer, context: u32) {
            self.settings.update(&json!({ "privateModel": { "baseUrl": server.url, "model": "m", "key": "", "contextTokens": context } }), Origin::Local);
        }

        async fn start(&self, questions: u8) -> Result<(), String> {
            self.practice.start(input("a job interview", questions)).await
        }

        fn engine(&self) -> Arc<FakeSocket> {
            self.socket.lock().unwrap().clone().unwrap()
        }

        fn say(&self, text: &str) {
            said(&self.engine(), text, "you", true);
        }

        /// What the engine gets of the captured sound.
        fn hears(&self) -> Vec<u8> {
            self.engine().audio.lock().unwrap().clear();
            self.session.send_audio(&[1; 8]);
            let audio = self.engine().audio.lock().unwrap().clone();
            audio
        }

        fn is_at(&self, phase: &str, n: usize) -> bool {
            let s = self.practice.state();
            s["phase"] == phase && s["n"] == n
        }

        async fn at(&self, phase: &str, n: usize) {
            until(&format!("{phase} {n} after {}", self.practice.state()), || self.is_at(phase, n)).await;
        }

        /// Answers question `n`, and presses Next.
        async fn answer(&self, n: usize, text: &str) {
            self.at("answering", n).await;
            if !text.is_empty() {
                self.say(text);
            }
            self.practice.next();
        }

        async fn speaks(&self) {
            until("the voice", || self.voice.speaking.load(Ordering::SeqCst)).await;
        }

        async fn has_asked(&self, requests: usize) {
            until("the request", || self.main.requests().len() == requests).await;
        }

        async fn ended(&self) -> Value {
            until("the end", || self.practice.state()["phase"] == "idle").await;
            self.practice.state()
        }

        /// The only stored meeting.
        fn stored(&self) -> Meeting {
            let mut all = self.meetings.list();
            assert_eq!(all.len(), 1, "{all:?}");
            all.remove(0)
        }

        fn turns(&self) -> Vec<(String, String)> {
            turns_of(&self.stored())
        }

        /// Nothing runs any more, and the microphone is free.
        async fn is_over(&self) {
            until("the session", || self.session.status() == "idle").await;
            until("the silence", || !self.voice.speaking.load(Ordering::SeqCst)).await;
            assert_eq!(self.practice.state()["phase"], "idle");
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(q, a)| (q.to_string(), a.to_string())).collect()
    }

    #[tokio::test]
    async fn three_questions_and_their_feedback_make_a_practice() {
        let r = rehearsal(vec![Reply::Text("**Question 1:** Neden biz?"), Reply::Text("Neden şimdi?"), Reply::Text("Neden sen?"), Reply::Text(FEEDBACK)]);
        r.settings.update(&json!({ "audioLanguage": "tr", "outputLanguage": "de" }), Origin::Local);
        let (seen, store) = (Arc::new(Mutex::new(vec![])), Arc::downgrade(&r.meetings));
        let log = seen.clone();
        r.meetings.on_changed(move |_| log.lock().unwrap().push(store.upgrade().unwrap().list().remove(0).status));

        r.start(3).await.unwrap();
        assert_eq!((r.session.status().as_str(), r.session.is_practice()), ("recording", true));
        r.answer(1, "I like the product").await;
        r.answer(2, "The timing is right").await;
        r.at("answering", 3).await;
        assert!(r.meetings.list().is_empty(), "nothing is stored before the end");
        r.answer(3, "I led the migration").await;
        let state = r.ended().await;

        let meeting = r.stored();
        assert_eq!(meeting.kind.as_deref(), Some("practice"));
        assert_eq!(meeting.transcript[0].channel.as_deref(), Some("them"));
        assert_eq!(r.turns(), pairs(&[("Neden biz?", "I like the product"), ("Neden şimdi?", "The timing is right"), ("Neden sen?", "I led the migration")]));
        assert_eq!((meeting.title.as_str(), meeting.status.as_str(), meeting.language.as_str(), meeting.local_only), ("Practice: a job interview", "completed", "tr", None));
        assert_eq!(meeting.practice, Some(PracticeAbout { who: "Ada".into(), topic: "a job interview".into(), use_documents: false }));
        assert_eq!(state, json!({ "phase": "idle", "n": 0, "total": 0, "question": "", "voice": true, "meetingId": meeting.id, "error": null }));
        assert_eq!(seen.lock().unwrap().first().map(String::as_str), Some("processing"), "stored before the feedback");

        let view = crate::archive::view(&meeting);
        assert_eq!((view["hasReport"].clone(), view["feedback"]["worked"].clone(), view["feedback"]["shortened"].clone()), (json!(true), json!(["Clear"]), json!(false)));
        assert_eq!(view["feedback"]["answers"][1], json!({ "question": "Neden şimdi?", "said": "The timing is right", "better": "The second one, better" }));
        assert_eq!(view["feedback"]["answers"][2]["better"], "");
        let summary = meeting.summary.unwrap();
        assert_eq!((summary["overview"].as_str(), summary["language"].as_str()), (Some("Clear; Add numbers"), Some("de")));

        let sent = r.main.requests();
        assert_eq!(sent.len(), 4, "3 questions and 1 feedback");
        assert!(!sent[0].contains("I like the product") && sent[1].contains("I like the product") && sent[2].contains("The timing is right"));
        assert!(sent[..3].iter().all(|b| b.contains("Respond in Turkish") && b.contains("Ada")));
        assert!(sent[3].contains("Respond in German") && sent[3].contains("I led the migration") && sent[3].contains("Ada"));
        assert_eq!(*r.voice.spoken.lock().unwrap(), pairs(&[("Neden biz?", "tr"), ("Neden şimdi?", "tr"), ("Neden sen?", "tr")]));
        assert!(r.private.requests().is_empty());

        // What the page was told, one after the other. The last one comes a moment after the state itself.
        until("the last state", || r.states.lock().unwrap().last().is_some_and(|s| s["phase"] == "idle")).await;
        let mut phases: Vec<String> = r.states.lock().unwrap().iter().map(|s| format!("{} {}", s["phase"].as_str().unwrap(), s["n"])).collect();
        phases.dedup();
        let expected = ["preparing 1", "speaking 1", "answering 1", "preparing 2", "speaking 2", "answering 2", "preparing 3", "speaking 3", "answering 3", "feedback 3", "idle 0"];
        assert_eq!(phases, expected);
    }

    #[tokio::test]
    async fn stronger_answers_are_in_the_language_of_the_practice_whatever_is_set_later() {
        let r = rehearsal(vec![Reply::Text("Neden biz?"), Reply::Text(FEEDBACK)]);
        r.settings.update(&json!({ "audioLanguage": "tr", "outputLanguage": "de" }), Origin::Local);
        r.start(1).await.unwrap();
        r.answer(1, "Ürünü seviyorum").await;
        r.ended().await;
        let id = r.stored().id;
        let written = || until("the end of the request", || !r.practice.running.has(&id));
        // Both settings have changed since; only the language to read the feedback in follows.
        r.settings.update(&json!({ "audioLanguage": "fr", "outputLanguage": "es" }), Origin::Local);
        written().await;
        r.practice.write_feedback(&id).unwrap();
        r.has_asked(3).await;
        written().await;
        let sent = r.main.requests();
        for (body, read) in [(&sent[1], "German"), (&sent[2], "Spanish")] {
            assert!(body.contains(&format!("Respond in {read}")) && body.contains("version of answer 1 in Turkish"), "{body}");
        }
        assert!(!sent[2].contains("French") && !sent[2].contains("German"));
        assert_eq!((r.stored().language.as_str(), r.stored().summary.unwrap()["language"].clone()), ("tr", json!("es")));

        // A record that does not say what was spoken: nothing is guessed.
        r.meetings.update(&id, false, |m| m.language = String::new());
        r.practice.write_feedback(&id).unwrap();
        r.has_asked(4).await;
        assert!(r.main.requests()[3].contains("Respond in Spanish") && !r.main.requests()[3].contains("only the stronger answers"));
    }

    #[tokio::test]
    async fn words_heard_outside_an_answer_are_in_none() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)]);
        r.voice.held.store(true, Ordering::SeqCst);
        r.start(2).await.unwrap();
        for n in 1..=2 {
            r.speaks().await;
            assert!(r.is_at("speaking", n));
            assert_eq!(r.hears(), [0; 8], "the engine must not hear the voice");
            r.say(&format!("Echo {n}"));
            r.voice.release.add_permits(1);
            r.at("answering", n).await;
            assert_eq!(r.hears(), [1; 8]);
            r.say(&format!("Answer {n}"));
            said(&r.engine(), "from the loudspeaker", "them", true);
            r.practice.next();
            until("the end of the answer", || !r.is_at("answering", n)).await;
            // After the last answer the session can be over already, and then nothing arrives at all.
            assert!(r.hears().iter().all(|byte| *byte == 0));
        }
        r.ended().await;
        assert_eq!(r.turns(), pairs(&[("Why us?", "Answer 1"), ("Why now?", "Answer 2")]));
        assert!(r.main.requests().iter().all(|b| !b.contains("Echo") && !b.contains("loudspeaker")));
    }

    #[tokio::test]
    async fn what_was_said_right_before_next_still_reaches_the_engine() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text("Why you?"), Reply::Text(FEEDBACK)]);
        r.start(3).await.unwrap();
        for n in 1..=3 {
            r.at("answering", n).await;
            r.say(&format!("Answer {n}"));
            r.engine().audio.lock().unwrap().clear();
            *r.in_mixer.lock().unwrap() = vec![7; 8];
            if n < 3 { r.practice.next() } else { r.practice.finish() }
            until(&format!("the end of answer {n}"), || *r.engine().audio.lock().unwrap() == [7; 8]).await;
        }
        r.ended().await;

        // After the X nobody needs it.
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        r.start(1).await.unwrap();
        r.at("answering", 1).await;
        *r.in_mixer.lock().unwrap() = vec![7; 8];
        r.practice.cancel();
        r.is_over().await;
        assert_eq!(r.in_mixer.lock().unwrap().len(), 8);
    }

    #[tokio::test]
    async fn the_engine_finishes_the_last_answer_and_only_that_one() {
        for end_now in [false, true] {
            // The words come much later than this test needs on a busy computer, and the practice still waits.
            let patient = Timing { settle: Duration::from_secs(60), ..QUICK };
            let r = rehearsal_with(vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)], vec![Reply::Text("Unused?")], patient, None);
            r.start(if end_now { 3 } else { 2 }).await.unwrap();
            r.answer(1, "I like the product").await;
            r.at("answering", 2).await;
            let engine = r.engine();
            assert!(engine.finished.lock().unwrap().is_empty(), "more is to be said");
            live_from(&engine, "The timing", "you");
            let done = engine.has_last_words();
            if end_now { r.practice.finish() } else { r.practice.next() }
            until("the engine", || !engine.finished.lock().unwrap().is_empty()).await;
            assert_eq!(*engine.finished.lock().unwrap(), [patient.settle], "the practice keeps its own limit");
            // Later than the quiet that ends any other answer.
            tokio::time::sleep(QUICK.quiet * 5).await;
            assert!(r.meetings.list().is_empty());
            r.say("The timing is right.");
            done.send(()).unwrap();
            r.ended().await;
            assert_eq!(r.turns(), pairs(&[("Why us?", "I like the product"), ("Why now?", "The timing is right.")]));
        }
    }

    #[tokio::test]
    async fn next_pressed_twice_moves_one_question() {
        let slow = Timing { after_voice: Duration::from_millis(300), ..QUICK };
        let r = rehearsal_with(vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)], vec![Reply::Text("Unused?")], slow, None);
        r.voice.held.store(true, Ordering::SeqCst);
        r.start(2).await.unwrap();
        r.speaks().await;
        // It stops the voice; the presses after it must not skip the question.
        r.practice.next();
        r.practice.next();
        until("the silence", || !r.voice.speaking.load(Ordering::SeqCst)).await;
        r.practice.next();
        r.at("answering", 1).await;
        assert_eq!(r.practice.state()["voice"], true, "stopped is not missing");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(r.is_at("answering", 1), "{}", r.practice.state());

        r.say("I like the product");
        r.practice.next();
        r.practice.next();
        r.at("preparing", 2).await;
        r.practice.next();
        r.speaks().await;
        assert!(r.is_at("speaking", 2));
        r.practice.next();
        // Nothing is said to the last one.
        r.answer(2, "").await;
        r.practice.next();
        r.ended().await;
        assert!(r.states.lock().unwrap().iter().all(|s| s["n"].as_u64().unwrap() <= 2));
        assert_eq!(r.turns(), pairs(&[("Why us?", "I like the product"), ("Why now?", "")]));
        assert_eq!(r.main.requests().len(), 3);
    }

    #[tokio::test]
    async fn a_skipped_question_stays_empty_and_the_practice_goes_on() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)]);
        r.start(2).await.unwrap();
        r.answer(1, "").await;
        r.answer(2, "It is time").await;
        r.ended().await;
        assert_eq!(r.turns(), pairs(&[("Why us?", ""), ("Why now?", "It is time")]));
        assert!(r.main.requests()[1].contains("ANSWER 1: (no answer)"));
    }

    #[tokio::test]
    async fn when_nothing_was_said_nothing_is_saved() {
        for now in [false, true] {
            let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text("Leaked?")]);
            r.start(2).await.unwrap();
            r.answer(1, "").await;
            r.at("answering", 2).await;
            if now { r.practice.finish() } else { r.practice.next() }
            let state = r.ended().await;
            assert_eq!((state["error"].as_str(), state["meetingId"].clone()), (Some(NOTHING_SAID), Value::Null));
            assert!(r.meetings.list().is_empty());
            assert_eq!(r.main.requests().len(), 2, "no feedback on nothing");
            r.is_over().await;
        }
    }

    #[tokio::test]
    async fn without_a_model_a_practice_does_not_start() {
        // Kept on this computer, and the main key is no way out.
        let r = rehearsal(vec![Reply::Text("Leaked?")]);
        r.settings.update(&json!({ "keepMeetingsLocal": true }), Origin::Local);
        assert_eq!(r.start(3).await.unwrap_err(), NO_PRIVATE_MODEL);
        r.settings.update(&json!({ "keepMeetingsLocal": false, "ownKey": null }), Origin::Local);
        assert_eq!(r.start(3).await.unwrap_err(), "Add your API key or a local model first, at the bottom of the Answers tab.");
        assert!(r.main.requests().is_empty() && r.private.requests().is_empty());
        assert!(r.states.lock().unwrap().is_empty() && r.socket.lock().unwrap().is_none(), "the microphone was never asked for");
        assert_eq!(r.practice.state()["phase"], "idle");
    }

    #[tokio::test]
    async fn a_private_practice_stays_with_the_model_it_began_with() {
        let r = rehearsal_with(vec![Reply::Text("Leaked?")], vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)], QUICK, None);
        let other = TestServer::start(vec![Reply::Text("Leaked?")]);
        r.set_private_model(&r.private, 4096);
        r.settings.update(&json!({ "keepMeetingsLocal": true }), Origin::Local);
        r.start(2).await.unwrap();
        r.at("answering", 1).await;
        r.set_private_model(&other, 4096);
        r.settings.update(&json!({ "keepMeetingsLocal": false }), Origin::Local);
        r.answer(1, "SECRET words").await;
        r.answer(2, "SECRET too").await;
        r.ended().await;
        let meeting = r.stored();
        assert_eq!((meeting.local_only, meeting.status.as_str()), (Some(true), "completed"));
        assert_eq!((r.private.requests().len(), r.main.requests().len(), other.requests().len()), (3, 0, 0));

        // Written again: still a private model, the one there is now.
        r.practice.write_feedback(&meeting.id).unwrap();
        until("the request", || other.requests().len() == 1).await;
        assert!(r.main.requests().is_empty());
    }

    #[tokio::test]
    async fn turned_private_midway_it_leaves_the_main_model_for_good() {
        let r = rehearsal_with(vec![Reply::Text("Why us?"), Reply::Text("Leaked?")], vec![Reply::Text("Why now?"), Reply::Text("Why you?"), Reply::Text(FEEDBACK)], QUICK, None);
        r.set_private_model(&r.private, 4096);
        let other = TestServer::start(vec![Reply::Text("Leaked?")]);
        r.start(3).await.unwrap();
        r.at("answering", 1).await;
        keep_local(&r.session, true);
        // It has its model from this moment on.
        r.set_private_model(&other, 4096);
        keep_local(&r.session, false);
        for (n, words) in [(1, "SECRET one"), (2, "SECRET two"), (3, "SECRET three")] {
            r.answer(n, words).await;
        }
        r.ended().await;
        assert_eq!((r.main.requests().len(), r.private.requests().len(), other.requests().len()), (1, 3, 0));
        assert_eq!((r.stored().local_only, r.stored().status.as_str()), (Some(true), "completed"));
    }

    #[tokio::test]
    async fn a_request_to_the_main_model_stops_when_the_practice_turns_private() {
        // The client sends a request once more after an error, 600 ms later: by then the practice is private.
        for fails in [true, false] {
            let mut shown = false;
            for _ in 0..50 {
                let held = if fails { Reply::Status(500) } else { Reply::Never };
                let r = rehearsal_with(vec![Reply::Text("Why us?"), held, Reply::Text("Leaked?")], vec![Reply::Text("Why now?")], QUICK, None);
                r.set_private_model(&r.private, 4096);
                r.start(2).await.unwrap();
                r.at("answering", 1).await;
                let before = std::time::Instant::now();
                r.answer(1, "I like the product").await;
                r.has_asked(2).await;
                keep_local(&r.session, true);
                if fails && before.elapsed() > Duration::from_millis(500) {
                    continue; // The computer is so busy that the client may have been first.
                }
                r.at("answering", 2).await;
                assert_eq!(r.practice.state()["question"], "Why now?");
                tokio::time::sleep(Duration::from_millis(800)).await;
                assert_eq!((r.main.requests().len(), r.private.requests().len()), (2, 1));
                r.practice.cancel();
                shown = true;
                break;
            }
            assert!(shown, "the switch was too late 50 times");
        }
    }

    #[tokio::test]
    async fn turned_private_without_a_private_model_it_stops_and_keeps_what_was_said() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text("Leaked?")]);
        r.start(3).await.unwrap();
        r.at("answering", 1).await;
        r.say("SECRET words");
        keep_local(&r.session, true);
        let state = r.ended().await;
        let meeting = r.stored();
        assert_eq!((state["error"].as_str(), state["meetingId"].as_str()), (Some(NO_PRIVATE_MODEL), Some(meeting.id.as_str())));
        assert_eq!((meeting.local_only, meeting.status.as_str(), meeting.report_error.as_deref()), (Some(true), "failed", Some(NO_PRIVATE_MODEL)));
        assert_eq!(r.turns(), pairs(&[("Why us?", "SECRET words")]));
        assert_eq!(r.main.requests().len(), 1);
        r.is_over().await;

        // The button says the same until there is a model. The switch does not matter any more.
        keep_local(&r.session, false);
        assert_eq!(r.practice.write_feedback(&meeting.id).unwrap_err(), NO_PRIVATE_MODEL);
        assert_eq!(r.stored(), meeting);
        r.set_private_model(&r.private, 4096);
        r.practice.write_feedback(&meeting.id).unwrap();
        until("the private request", || r.private.requests().len() == 1).await;
        assert_eq!(r.main.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_question_that_failed_is_asked_for_again_with_all_answers() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Status(401), Reply::Text("**Question 2:**"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)]);
        r.start(2).await.unwrap();
        r.answer(1, "I like the product").await;
        r.at("error", 2).await;
        assert!(r.practice.state()["error"].as_str().unwrap().contains("rejected the API key"), "{}", r.practice.state());
        r.practice.next();
        until("the empty reply", || r.practice.state()["error"].as_str().is_some_and(|e| e.starts_with("The model gave no question"))).await;
        assert!(r.is_at("error", 2));
        r.practice.next();
        r.answer(2, "It is time").await;
        assert_eq!(r.ended().await["error"], Value::Null);
        assert_eq!(r.turns(), pairs(&[("Why us?", "I like the product"), ("Why now?", "It is time")]));
        assert!(r.main.requests()[1..].iter().all(|b| b.contains("I like the product")));

        // Ended instead: the answers so far still count.
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Status(401), Reply::Text(FEEDBACK)]);
        r.start(2).await.unwrap();
        r.answer(1, "I like the product").await;
        r.at("error", 2).await;
        r.practice.finish();
        assert_eq!(r.ended().await["error"], Value::Null);
        assert_eq!((r.turns(), r.stored().status.as_str()), (pairs(&[("Why us?", "I like the product")]), "completed"));
    }

    #[tokio::test]
    async fn a_feedback_that_failed_leaves_the_practice_stored() {
        for way in ["next", "finish", "cancel"] {
            let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Status(401), Reply::Text("I would rather not."), Reply::Text(FEEDBACK)]);
            r.start(1).await.unwrap();
            r.answer(1, "I like the product").await;
            r.at("error", 1).await;
            let (state, meeting) = (r.practice.state(), r.stored());
            assert_eq!((meeting.status.as_str(), state["meetingId"].as_str(), state["error"].as_str()), ("failed", Some(meeting.id.as_str()), meeting.report_error.as_deref()));
            assert!(meeting.report_error.as_ref().unwrap().contains("rejected the API key"));
            assert_eq!(r.session.status(), "idle", "nobody listens any more");
            let refused = || r.stored().report_error.is_some_and(|e| e.starts_with("The model's answer was not feedback"));
            if way == "next" {
                r.practice.next();
                until("the second failure", refused).await;
                r.at("error", 1).await;
                r.practice.next();
                assert_eq!(r.ended().await["meetingId"], meeting.id);
            } else {
                if way == "finish" { r.practice.finish() } else { r.practice.cancel() }
                assert_eq!((r.practice.state()["phase"].as_str(), r.practice.state()["error"].clone()), (Some("idle"), Value::Null));
                assert_eq!(r.practice.state()["meetingId"], if way == "finish" { json!(meeting.id) } else { Value::Null });
                r.practice.stop().await;
                assert_eq!(r.stored(), meeting, "leaving it changes nothing");
                // The button in the Meetings tab.
                r.practice.write_feedback(&meeting.id).unwrap();
                until("the second failure", refused).await;
                until("its end", || !r.practice.running.has(&meeting.id)).await;
                r.practice.write_feedback(&meeting.id).unwrap();
            }
            until("the feedback", || r.stored().status == "completed").await;
            assert_eq!((r.stored().report_error, crate::archive::view(&r.stored())["feedback"]["worked"].clone()), (None, json!(["Clear"])));
            assert_eq!(r.main.requests().len(), 4);
            assert!(r.main.requests()[3].contains("I like the product") && r.main.requests()[3].contains("Ada"), "rebuilt from what is stored");
        }
    }

    #[tokio::test]
    async fn end_now_keeps_the_questions_answered_so_far() {
        for (at, expected) in [
            ("answering, said", pairs(&[("Why us?", "I like the product"), ("Why now?", "It is time")])),
            ("answering", pairs(&[("Why us?", "I like the product")])),
            ("speaking", pairs(&[("Why us?", "I like the product")])),
            ("preparing", pairs(&[("Why us?", "I like the product and the people")])),
        ] {
            let second = if at == "preparing" { Reply::Never } else { Reply::Text("Why now?") };
            let r = rehearsal(vec![Reply::Text("Why us?"), second, Reply::Text(FEEDBACK)]);
            r.start(3).await.unwrap();
            r.at("answering", 1).await;
            r.voice.held.store(at == "speaking", Ordering::SeqCst);
            r.answer(1, "I like the product").await;
            match at {
                "preparing" => {
                    r.has_asked(2).await;
                    r.say("and the people"); // the engine was slow with it
                }
                "speaking" => r.speaks().await,
                _ => r.at("answering", 2).await,
            }
            if at == "answering, said" {
                r.say("It is time");
            }
            r.practice.finish();
            // Or it is all over already.
            assert!(["feedback", "idle"].contains(&r.practice.state()["phase"].as_str().unwrap()), "{at}");
            r.practice.finish();
            r.practice.next();
            assert_eq!(r.ended().await["error"], Value::Null, "{at}");
            assert_eq!(r.turns(), expected, "{at}");
            assert_eq!((r.stored().status.as_str(), r.main.requests().len()), ("completed", 3), "{at}");
            r.is_over().await;
        }
    }

    #[tokio::test]
    async fn a_practice_that_is_given_up_leaves_nothing() {
        for way in ["cancel", "the X", "Finish"] {
            for at in ["preparing", "speaking", "answering", "settling", "error"] {
                let what = format!("{way} while {at}");
                let second = match at {
                    "preparing" => Reply::Never,
                    "error" => Reply::Status(401),
                    _ => Reply::Text("Why now?"),
                };
                let r = rehearsal(vec![Reply::Text("Why us?"), second, Reply::Text("Why them?")]);
                r.start(3).await.unwrap();
                r.at("answering", 1).await;
                r.voice.held.store(at == "speaking", Ordering::SeqCst);
                r.answer(1, "I like the product").await;
                match at {
                    "preparing" => r.has_asked(2).await,
                    "speaking" => r.speaks().await,
                    "error" => r.at("error", 2).await,
                    "answering" => r.at("answering", 2).await,
                    _ => r.answer(2, "It is time").await,
                }
                match way {
                    "cancel" => r.practice.cancel(),
                    "the X" => drop(r.session.cancel()),
                    _ => assert!(r.session.finish().await.is_none()),
                }
                let nothing = json!({ "phase": "idle", "n": 0, "total": 0, "question": "", "voice": true, "meetingId": null, "error": null });
                assert_eq!(r.practice.state(), nothing, "{what}");
                r.is_over().await;

                // A meeting that follows at once has the microphone for itself, and nothing comes back.
                r.session.start().await.unwrap();
                r.say("The launch is in May");
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(r.hears(), [1; 8], "{what}");
                assert_eq!((r.session.status().as_str(), r.practice.state()), ("recording", nothing), "{what}");
                assert!(r.meetings.list().is_empty(), "{what}");
                assert_eq!(r.session.finish().await.unwrap().full_transcript_text, "You: The launch is in May");
                // Neither does another practice find anything of this one.
                r.voice.held.store(false, Ordering::SeqCst);
                r.start(3).await.unwrap();
                r.at("answering", 1).await;
                assert!(!r.main.requests().last().unwrap().contains("I like the product"));
                r.practice.cancel();
            }
        }
    }

    /// The answers in `said`, and the conversation is over: the page says so, but the last words still settle. Of the
    /// last answer one sentence is finished, one waits for its second pass, and one is still being spoken. Or it is
    /// all still being spoken, when `live`.
    async fn settling(ending: &str, questions: u8, live: bool) -> Rehearsal {
        let slow = Timing { settle: Duration::from_secs(60), stop: Duration::from_secs(20), ..QUICK };
        let mut replies = vec![Reply::Text("Why us?"), Reply::Text("Why now?"), Reply::Text(FEEDBACK)];
        let last = usize::from(questions);
        let r = rehearsal_with(replies.split_off(2 - last), vec![Reply::Text("Unused?")], slow, None);
        r.start(questions).await.unwrap();
        if questions == 2 {
            r.answer(1, "I like the product").await;
        }
        r.at("answering", last).await;
        if live {
            live_from(&r.engine(), "It is time for us too", "you");
        } else {
            r.say("It is time");
            live_from(&r.engine(), "too", "you");
            let engine = Arc::downgrade(&r.engine());
            let asked = AtomicBool::new(false);
            *r.engine().at_the_end.lock().unwrap() = Some(Arc::new(move || {
                if !asked.swap(true, Ordering::SeqCst) {
                    said(&engine.upgrade().unwrap(), "for us", "you", true);
                }
            }));
        }
        // Somebody still speaks, so the wait goes on when the last words are taken: only leaving ends it.
        r.engine().speech.store(true, Ordering::SeqCst);
        if ending == "Next" { r.practice.next() } else { r.practice.finish() }
        r.at("feedback", last).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(r.meetings.list().is_empty(), "it is not stored yet");
        r
    }

    #[tokio::test]
    async fn a_finished_practice_is_kept_whatever_comes_next() {
        for (ending, way) in ["Next", "End now"].into_iter().flat_map(|ending| ["cancel", "the X", "Finish", "quit", "cancel and the X"].map(|way| (ending, way))) {
            for (questions, live) in [(2, false), (2, true), (1, true)] {
                let what = format!("{questions} questions, {ending}, then {way}, live: {live}");
                let r = settling(ending, questions, live).await;
                match way {
                    "cancel" => r.practice.cancel(),
                    "cancel and the X" => {
                        r.practice.cancel();
                        r.session.cancel();
                    }
                    "the X" => drop(r.session.cancel()),
                    "Finish" => assert!(r.session.finish().await.is_none()),
                    _ => {
                        r.practice.stop().await;
                        assert_eq!((r.meetings.list().len(), r.session.status().as_str()), (1, "idle"), "{what}: the app may go now");
                    }
                }
                assert_eq!((r.practice.state()["phase"].as_str(), r.practice.state()["error"].clone()), (Some("idle"), Value::Null), "{what}");
                if way == "cancel" {
                    r.is_over().await;
                }
                // A meeting at once: its start clears what the session has heard.
                r.session.start().await.unwrap();
                until(&format!("the practice after {what}"), || !r.meetings.list().is_empty()).await;
                let answers = [("Why us?", "I like the product"), ("Why now?", "It is time for us too")];
                assert_eq!(r.turns(), pairs(&answers[2 - usize::from(questions)..]), "{what}");
                assert_eq!((r.stored().status.as_str(), r.stored().report_error, r.stored().is_practice()), ("failed", None, true), "{what}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!(r.main.requests().len(), usize::from(questions), "{what}: nobody waits for a feedback");
                r.say("The launch is in May");
                assert_eq!(r.session.finish().await.unwrap().full_transcript_text, "You: The launch is in May");
            }
        }
    }

    #[tokio::test]
    async fn a_practice_that_is_left_at_next_does_not_touch_the_meeting_after_it() {
        // Next waits for the sound that is still on its way. Meanwhile the X is pressed, and a meeting begins. More than
        // once, because what the practice then looks at first is left to chance.
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        for _ in 0..12 {
            r.start(1).await.unwrap();
            r.at("answering", 1).await;
            *r.in_mixer.lock().unwrap() = vec![7; 8];
            let works = r.mixer_works.lock().await;
            r.practice.next();
            until("the wait for the sound", || r.in_mixer.lock().unwrap().is_empty()).await;
            r.session.cancel();
            r.session.start().await.unwrap();
            let (engine, asked) = (r.engine(), Arc::new(Mutex::new(0)));
            let count = asked.clone();
            *engine.at_the_end.lock().unwrap() = Some(Arc::new(move || *count.lock().unwrap() += 1));
            live_from(&engine, "The launch", "you");
            drop(works);
            let task = r.practice.state.lock().unwrap().task.take().unwrap();
            tokio::time::timeout(Duration::from_secs(20), task).await.expect("the end of the practice").unwrap();

            // An engine that was told to finish hears nothing of the meeting any more.
            assert!(engine.finished.lock().unwrap().is_empty(), "the meeting's engine was told that no more speech comes");
            assert_eq!((*asked.lock().unwrap(), r.session.segment_count(), r.session.status().as_str()), (0, 0, "recording"));
            r.say("The launch is in May");
            assert_eq!(r.session.finish().await.unwrap().full_transcript_text, "You: The launch is in May");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_finished_practice_is_kept_when_this_service_hears_late_that_it_was_left() {
        // The X and Finish end the session first, and tell this service a moment later. Meanwhile the wait for the last
        // words sees that there is no session any more, and a meeting can begin.
        for (way, meeting) in [("the X", false), ("the X", true), ("Finish", false), ("Finish", true)] {
            let what = format!("{way}, a meeting at once: {meeting}");
            let r = settling("Next", 1, true).await;
            let (closing, is_closing) = std::sync::mpsc::channel();
            let (go_on, may_go_on) = std::sync::mpsc::channel::<()>();
            let held = Mutex::new((closing, may_go_on));
            let calls = AtomicU64::new(0);
            *r.engine().at_the_end.lock().unwrap() = Some(Arc::new(move || {
                // It was asked for the last words before. Now it is closed.
                if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                    let (closing, may_go_on) = &*held.lock().unwrap();
                    closing.send(()).unwrap();
                    let _ = may_go_on.recv_timeout(Duration::from_secs(20));
                }
            }));
            let session = r.session.clone();
            let leaving = std::thread::spawn(move || if way == "the X" { drop(session.cancel()) } else { assert!(tauri::async_runtime::block_on(session.finish()).is_none()) });
            is_closing.recv().unwrap();
            if meeting {
                r.session.start().await.unwrap();
            }
            until("the practice", || !r.meetings.list().is_empty()).await;
            go_on.send(()).unwrap();
            leaving.join().unwrap();
            assert_eq!((r.practice.state()["phase"].as_str(), r.stored().status.as_str(), r.turns()), (Some("idle"), "failed", pairs(&[("Why now?", "It is time for us too")])), "{what}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(r.main.requests().len(), 1, "{what}: nobody waits for a feedback");
            assert_eq!(r.session.status(), if meeting { "recording" } else { "idle" }, "{what}");
        }
    }

    #[tokio::test]
    async fn a_second_look_at_what_was_said_does_not_replace_the_first() {
        // The page's Cancel and the X at once: both copy the words, and the X clears them in between.
        let r = settling("Next", 2, false).await;
        let run = r.practice.current_run().unwrap();
        r.practice.keep_words(&run);
        let first: Vec<String> = run.facts().heard.iter().flatten().map(|s| s.text.clone()).collect();
        assert_eq!(first, ["I like the product", "It is time"]);
        r.session.cancel();
        assert_eq!(r.session.segment_count(), 0);
        r.practice.keep_words(&run);
        assert_eq!(run.facts().heard.as_ref().map(Vec::len), Some(first.len()));
    }

    #[tokio::test]
    async fn a_last_sentence_that_never_ends_is_in_the_answer_too() {
        // Nobody leaves: the wait for the engine is over, and it has not finished the sentence.
        for ending in ["Next", "End now"] {
            let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text(FEEDBACK)]);
            r.start(1).await.unwrap();
            r.at("answering", 1).await;
            live_from(&r.engine(), "I like the product", "you");
            if ending == "Next" { r.practice.next() } else { r.practice.finish() }
            assert_eq!(r.ended().await["error"], Value::Null, "{ending}");
            assert_eq!((r.turns(), r.stored().status.as_str()), (pairs(&[("Why us?", "I like the product")]), "completed"), "{ending}");
        }

        // The next question is already being written.
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Never, Reply::Text(FEEDBACK)]);
        r.start(2).await.unwrap();
        r.at("answering", 1).await;
        live_from(&r.engine(), "I like the product", "you");
        r.practice.next();
        r.has_asked(2).await;
        r.practice.finish();
        r.ended().await;
        assert_eq!(r.turns(), pairs(&[("Why us?", "I like the product")]));
    }

    #[tokio::test]
    async fn a_finished_practice_that_is_left_is_stored_like_any_other() {
        // Skipped with Next, the last question stays; still open at End now, it goes.
        let slow = Timing { quiet: Duration::from_millis(300), stop: Duration::from_secs(20), ..QUICK };
        for (ending, turns) in [("Next", pairs(&[("Why us?", "I like the product"), ("Why now?", "")])), ("End now", pairs(&[("Why us?", "I like the product")]))] {
            let r = rehearsal_with(vec![Reply::Text("Why us?"), Reply::Text("Why now?")], vec![Reply::Text("Unused?")], slow, None);
            r.start(2).await.unwrap();
            r.answer(1, "I like the product").await;
            r.at("answering", 2).await;
            if ending == "Next" { r.practice.next() } else { r.practice.finish() }
            r.at("feedback", 2).await;
            r.practice.stop().await;
            assert_eq!(r.turns(), turns, "{ending}");
        }

        // Nothing was said: there is nothing to keep.
        let r = rehearsal_with(vec![Reply::Text("Why us?")], vec![Reply::Text("Unused?")], slow, None);
        r.start(1).await.unwrap();
        r.answer(1, "").await;
        r.at("feedback", 1).await;
        r.practice.stop().await;
        assert!(r.meetings.list().is_empty());

        // A private one stays private, and nothing of it is sent.
        let r = settling("Next", 2, true).await;
        r.set_private_model(&r.private, 4096);
        keep_local(&r.session, true);
        r.practice.stop().await;
        assert_eq!((r.stored().local_only, r.stored().status.as_str()), (Some(true), "failed"));
        assert_eq!((r.main.requests().len(), r.private.requests().len()), (2, 0));
    }

    #[tokio::test]
    async fn quitting_in_the_middle_stores_the_answers_so_far() {
        let patient = Timing { stop: Duration::from_secs(20), ..QUICK };
        // In the order of a practice: the moment, what the last answer is then, and what is stored.
        let first = ("Why us?", "I like the product");
        for (at, stored) in [
            ("the first question", vec![]),
            ("preparing", vec![first]),
            ("error", vec![first]),
            ("speaking", vec![first]),
            ("answering", vec![first]),
            ("a word", vec![first, ("Why now?", "It is")]),
            ("settling", vec![first, ("Why now?", "It is time")]),
        ] {
            let second = match at {
                "preparing" => Reply::Never,
                "error" => Reply::Status(401),
                _ => Reply::Text("Why now?"),
            };
            let r = rehearsal_with(vec![Reply::Text("Why us?"), second, Reply::Never], vec![Reply::Text("Unused?")], patient, None);
            r.start(3).await.unwrap();
            r.at("answering", 1).await;
            assert_eq!(r.practice.draft(), None, "nobody has answered yet");
            if at != "the first question" {
                r.voice.held.store(at == "speaking", Ordering::SeqCst);
                r.answer(1, first.1).await;
            }
            match at {
                "the first question" => {}
                "preparing" => r.has_asked(2).await,
                "speaking" => r.speaks().await,
                "error" => r.at("error", 2).await,
                "a word" => {
                    r.at("answering", 2).await;
                    live_from(&r.engine(), "It is", "you");
                }
                "settling" => r.answer(2, "It is time").await,
                _ => r.at("answering", 2).await,
            }
            // What a crash in this moment would leave: all but the words of an unfinished sentence.
            let draft = r.practice.draft();
            let settled = Arc::new(AtomicBool::new(false));
            let told = settled.clone();
            r.practice.events.on("settled", move |_| told.store(true, Ordering::SeqCst));

            r.practice.stop().await;
            assert!(!r.voice.speaking.load(Ordering::SeqCst) && r.session.status() == "idle", "{at}: the app may go now");
            assert!(settled.load(Ordering::SeqCst) && r.practice.draft().is_none(), "{at}");
            let requests = r.main.requests().len();
            if stored.is_empty() {
                assert!(r.meetings.list().is_empty() && draft.is_none(), "{at}");
                continue;
            }
            let (meeting, draft) = (r.stored(), draft.unwrap());
            assert_eq!(r.turns(), pairs(&stored), "{at}");
            assert_eq!((meeting.kind.as_deref(), meeting.status.as_str(), meeting.report_error.clone(), meeting.summary.clone()), (Some("practice"), "failed", None, None), "{at}");
            assert_eq!((&draft.id, draft.start_time, &draft.title, &draft.practice), (&meeting.id, meeting.start_time, &meeting.title, &meeting.practice), "{at}");
            assert_eq!(turns_of(&draft), pairs(if at == "a word" { &stored[..1] } else { &stored }), "{at}");
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(r.main.requests().len(), requests, "{at}: no feedback");
        }
    }

    #[tokio::test]
    async fn the_copy_for_the_next_start_goes_with_every_normal_end() {
        let patient = Timing { stop: Duration::from_secs(20), ..QUICK };
        for end in ["Finish", "the X", "quit in a practice", "the X in a practice", "a practice to its end"] {
            let r = rehearsal_with(vec![Reply::Text("Why us?"), Reply::Text(FEEDBACK)], vec![Reply::Text("Unused?")], patient, None);
            keep_local(&r.session, end == "Finish"); // no report follows, which would change the archive again
            let dir = crate::test_dir::test_dir("unfinished-end");
            let copies = || std::fs::read_dir(&dir).into_iter().flatten().count();
            let (session, practice) = (Arc::downgrade(&r.session), Arc::downgrade(&r.practice));
            let draft = move || session.upgrade().and_then(|s| s.draft()).or_else(|| practice.upgrade().and_then(|p| p.draft()));
            let unfinished = crate::unfinished::Unfinished::new(&dir, Arc::new(draft));
            unfinished.follow(&r.session, &r.practice, &r.meetings);
            if end.contains("practice") {
                r.start(1).await.unwrap();
                r.at("answering", 1).await;
            } else {
                r.session.start().await.unwrap();
            }
            r.say("I like the product");
            unfinished.save().unwrap(); // the minute
            assert_eq!(copies(), 1, "{end}");
            match end {
                "Finish" => drop(r.session.finish().await.unwrap()),
                "the X" | "the X in a practice" => drop(r.session.cancel()),
                "quit in a practice" => r.practice.stop().await,
                _ => {
                    r.practice.next();
                    r.ended().await;
                }
            }
            until(end, || copies() == 0).await;
            assert_eq!(r.meetings.list().len(), usize::from(!end.contains("the X")), "{end}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn a_quit_and_a_log_out_at_once_both_wait_until_the_practice_is_stored() {
        let patient = Timing { stop: Duration::from_secs(20), ..QUICK };
        let r = rehearsal_with(vec![Reply::Text("Why us?"), Reply::Text("Why now?")], vec![Reply::Text("Unused?")], patient, None);
        r.start(2).await.unwrap();
        r.answer(1, "I like the product").await;
        r.at("answering", 2).await;
        r.voice.stops_after.store(100, Ordering::SeqCst);
        let stored = || r.meetings.list().len();
        let stop = || async {
            r.practice.stop().await;
            stored()
        };
        assert_eq!(tokio::join!(stop(), stop(), stop()), (1, 1, 1));
    }

    #[tokio::test]
    async fn quitting_does_not_wait_forever() {
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        r.voice.held.store(true, Ordering::SeqCst);
        r.voice.stops_after.store(60_000, Ordering::SeqCst);
        r.start(1).await.unwrap();
        r.speaks().await;
        let began = std::time::Instant::now();
        r.practice.stop().await;
        assert!((Duration::from_millis(400)..Duration::from_secs(3)).contains(&began.elapsed()), "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn a_practice_given_up_before_its_turn_opens_no_session() {
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        let started = Arc::new(Mutex::new(0));
        let count = started.clone();
        r.session.events.on("started", move |_| *count.lock().unwrap() += 1);
        r.voice.held.store(true, Ordering::SeqCst);
        r.voice.stops_after.store(2000, Ordering::SeqCst);
        r.start(3).await.unwrap();
        r.speaks().await;
        r.practice.cancel();
        let practice = r.practice.clone();
        let next = tokio::spawn(async move { practice.start(input("sales", 5)).await });
        until("the next practice", || r.is_at("preparing", 1)).await;
        r.practice.cancel();
        assert_eq!(next.await.unwrap().unwrap_err(), "Cancelled.");
        r.is_over().await;
        assert_eq!(*started.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn what_a_model_thinks_is_neither_read_aloud_nor_stored() {
        let r = rehearsal(vec![
            Reply::Text("<think>Should I ask about money?\nNo.</think>\n\nWhy us?"),
            // Some servers leave out the opening tag.
            Reply::Text("The user was short.\nWORKED\n- Nothing\n</think>\nWORKED\n- Clear"),
        ]);
        r.start(1).await.unwrap();
        r.answer(1, "I like the product").await;
        r.ended().await;
        assert_eq!(*r.voice.spoken.lock().unwrap(), pairs(&[("Why us?", "en")]));
        assert_eq!(crate::archive::view(&r.stored())["feedback"]["worked"], json!(["Clear"]));
    }

    #[tokio::test]
    async fn a_repeat_that_fails_leaves_the_old_feedback() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text(FEEDBACK), Reply::Status(401), Reply::Never]);
        r.start(1).await.unwrap();
        r.answer(1, "I like the product").await;
        r.ended().await;
        let id = r.stored().id;
        let written = || until("the end of the request", || !r.practice.running.has(&id));
        written().await;
        r.practice.write_feedback(&id).unwrap();
        written().await;
        let shown = || (r.stored().status, crate::archive::view(&r.stored())["feedback"]["worked"].clone());
        assert_eq!(shown(), ("completed".to_string(), json!(["Clear"])));
        assert!(r.stored().report_error.unwrap().contains("rejected the API key"), "it says why nothing changed");

        // The app is closed during another repeat, and starts again.
        r.practice.write_feedback(&id).unwrap();
        r.has_asked(4).await;
        assert_eq!(shown().0, "processing");
        let llm = Arc::new(Llm::new(r.settings.clone()));
        let restarted = crate::reports::ReportGenerator::new(llm, PrivateModelService::new(r.settings.clone()), r.meetings.clone(), r.settings.clone());
        restarted.resume_unfinished().await;
        assert_eq!(shown(), ("completed".to_string(), json!(["Clear"])));
    }

    #[tokio::test]
    async fn giving_up_during_the_feedback_keeps_the_practice() {
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Never, Reply::Text(FEEDBACK)]);
        r.start(1).await.unwrap();
        r.answer(1, "I like the product").await;
        r.has_asked(2).await;
        assert!(r.is_at("feedback", 1));
        assert_eq!(r.start(3).await.unwrap_err(), "Finish the current practice first.");
        // The button in the Meetings tab meanwhile: it is being written already.
        r.practice.write_feedback(&r.stored().id).unwrap();
        r.practice.cancel();
        assert_eq!(r.practice.state()["phase"], "idle");
        until("the end of the request", || r.stored().status == "failed").await;
        assert_eq!((r.stored().report_error, r.turns()), (None, pairs(&[("Why us?", "I like the product")])));
        until("its end", || !r.practice.running.has(&r.stored().id)).await;
        r.practice.write_feedback(&r.stored().id).unwrap();
        until("the feedback", || r.stored().status == "completed").await;
        assert_eq!(r.main.requests().len(), 3);
    }

    #[tokio::test]
    async fn a_meeting_during_the_feedback_goes_on() {
        // The repeat after the error comes 600 ms later.
        let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Status(500), Reply::Text(FEEDBACK)]);
        r.start(1).await.unwrap();
        r.answer(1, "I like the product").await;
        r.has_asked(2).await;
        r.session.start().await.unwrap();
        r.say("The launch is in May");
        let state = r.ended().await;
        assert_eq!((state["meetingId"].as_str(), r.stored().status.as_str()), (Some(r.stored().id.as_str()), "completed"));
        assert_eq!(r.turns(), pairs(&[("Why us?", "I like the product")]));
        assert_eq!((r.session.status().as_str(), r.hears()), ("recording", vec![1; 8]));
        assert_eq!(r.session.finish().await.unwrap().full_transcript_text, "You: The launch is in May");
    }

    #[tokio::test]
    async fn one_practice_at_a_time_and_none_during_a_meeting() {
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        r.session.start().await.unwrap();
        assert_eq!(r.start(3).await.unwrap_err(), "Finish the current meeting first.");
        assert_eq!((r.session.status().as_str(), r.practice.state()["phase"].as_str()), ("recording", Some("idle")));
        r.say("The launch is in May");
        assert_eq!(r.session.finish().await.unwrap().full_transcript_text, "You: The launch is in May");

        r.start(3).await.unwrap();
        r.at("answering", 1).await;
        let before = r.practice.state();
        assert_eq!(r.start(5).await.unwrap_err(), "Finish the current practice first.");
        assert_eq!((r.practice.state(), r.session.status().as_str()), (before, "recording"));
        for _ in 0..20 {
            // Without waiting for the old one to be gone.
            r.practice.cancel();
            r.start(3).await.unwrap();
        }
        r.at("answering", 1).await;
        r.practice.cancel();
        assert!(r.practice.start(input(" \n", 3)).await.is_err(), "about nothing");
        r.is_over().await;
    }

    #[tokio::test]
    async fn a_new_practice_waits_until_the_old_one_is_silent() {
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        r.voice.held.store(true, Ordering::SeqCst);
        r.voice.stops_after.store(200, Ordering::SeqCst);
        r.start(3).await.unwrap();
        r.speaks().await;
        r.practice.cancel();
        let practice = r.practice.clone();
        let next = tokio::spawn(async move { practice.start(input("sales", 5)).await });
        until("the next practice", || r.is_at("preparing", 1)).await;
        assert!(r.voice.speaking.load(Ordering::SeqCst));
        // The old session still reports, such as a reconnect: that is not about the next practice.
        r.session.events.emit("state", &r.session.state());
        r.voice.held.store(false, Ordering::SeqCst);
        assert_eq!(next.await.unwrap(), Ok(()));
        assert!(!r.voice.speaking.load(Ordering::SeqCst));
        r.at("answering", 1).await;
        assert_eq!((r.practice.state()["total"].clone(), r.hears()), (json!(5), vec![1; 8]));
        r.practice.cancel();
        r.is_over().await;
    }

    #[tokio::test]
    async fn a_lost_engine_ends_the_practice_with_what_was_said() {
        let lost = "Connection lost. Press resume to reconnect.";
        for words in ["I like the product", ""] {
            let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text(FEEDBACK)]);
            r.start(3).await.unwrap();
            r.at("answering", 1).await;
            if !words.is_empty() {
                r.say(words);
            }
            lose_for_good(&r.session, &r.engine());
            let state = r.ended().await;
            assert_eq!(state["error"], lost);
            r.is_over().await;
            if words.is_empty() {
                assert!(r.meetings.list().is_empty());
            } else {
                assert_eq!(state["meetingId"], r.stored().id);
                assert_eq!((r.turns(), r.stored().status.as_str()), (pairs(&[("Why us?", words)]), "completed"));
            }
        }
    }

    #[tokio::test]
    async fn a_microphone_that_does_not_open_ends_the_practice() {
        let r = rehearsal(vec![Reply::Text("Why us?")]);
        r.start(3).await.unwrap();
        r.practice.microphone_failed("No microphone");
        let state = r.ended().await;
        assert_eq!((state["error"].as_str(), state["meetingId"].clone()), (Some("No microphone"), Value::Null));
        r.is_over().await;
        assert!(r.meetings.list().is_empty());

        // A new start clears it. Without a practice it is not the practice's error.
        r.start(3).await.unwrap();
        assert_eq!(r.practice.state()["error"], Value::Null);
        r.practice.cancel();
        r.practice.microphone_failed("No microphone");
        r.is_over().await;
        r.session.start().await.unwrap();
        r.practice.microphone_failed("No microphone");
        assert_eq!((r.session.status().as_str(), r.practice.state()["error"].clone()), ("recording", Value::Null));
    }

    #[tokio::test]
    async fn without_a_voice_the_question_is_only_shown() {
        // At once: there is no voice to wait out.
        let slow = Timing { after_voice: Duration::from_secs(60), ..QUICK };
        let r = rehearsal_with(vec![Reply::Text("Why us?")], vec![Reply::Text("Unused?")], slow, None);
        r.voice.exists.store(false, Ordering::SeqCst);
        r.start(2).await.unwrap();
        r.at("answering", 1).await;
        let state = r.practice.state();
        assert_eq!((state["voice"].clone(), state["question"].as_str()), (json!(false), Some("Why us?")));
        r.practice.cancel();
    }

    #[tokio::test]
    async fn the_documents_go_along_only_when_asked_for() {
        for use_documents in [true, false] {
            let r = rehearsal(vec![Reply::Text("Why us?"), Reply::Text(FEEDBACK)]);
            r.settings.update(&json!({ "prompts": [{ "id": "p", "name": "P", "content": "Help.", "notes": "NOTES-7" }], "activePromptId": "p" }), Origin::Local);
            r.documents.add("cv.pdf", "RUST-9 for five years").unwrap();
            r.practice.start(PracticeInput { use_documents, ..input("a job interview", 1) }).await.unwrap();
            r.answer(1, "I like the product").await;
            r.ended().await;
            r.practice.write_feedback(&r.stored().id).unwrap();
            r.has_asked(3).await;
            for body in r.main.requests() {
                assert_eq!((body.contains("NOTES-7"), body.contains("RUST-9")), (use_documents, use_documents), "{body}");
            }
        }
    }

    #[tokio::test]
    async fn long_answers_are_shortened_for_a_small_private_model() {
        let r = rehearsal_with(vec![Reply::Text("Leaked?")], vec![Reply::Text("Why us?"), Reply::Text(FEEDBACK)], QUICK, None);
        r.set_private_model(&r.private, 2048);
        r.settings.update(&json!({ "keepMeetingsLocal": true }), Origin::Local);
        r.start(1).await.unwrap();
        let long = format!("start {}end", "word ".repeat(1500));
        r.answer(1, &long).await;
        r.ended().await;
        let view = crate::archive::view(&r.stored());
        assert_eq!((view["feedback"]["shortened"].clone(), view["feedback"]["answers"][0]["said"].as_str()), (json!(true), Some(long.as_str())));
        assert!(!r.private.requests()[1].contains(&long) && r.private.requests()[1].len() < 4000);
        assert!(r.main.requests().is_empty());
    }

    #[tokio::test]
    async fn feedback_is_written_for_stored_practices_only() {
        let r = rehearsal(vec![Reply::Never]);
        r.meetings.save(Meeting { id: "m".into(), full_transcript_text: "Them: hi".into(), ..Default::default() }, false);
        for id in ["m", "nope"] {
            assert_eq!(r.practice.write_feedback(id).unwrap_err(), "This meeting could not be found.");
        }
        // A record that does not say what it was about.
        let segment = |channel: &str, text: &str| Segment { text: text.into(), channel: Some(channel.into()), ..Default::default() };
        r.meetings.save(Meeting { id: "p".into(), kind: Some("practice".into()), title: "Practice: sales".into(), transcript: vec![segment("them", "Why us?"), segment("you", "It works")], ..Default::default() }, false);
        r.practice.write_feedback("p").unwrap();
        r.practice.write_feedback("p").unwrap();
        r.has_asked(1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(r.main.requests().len(), 1, "one at a time");
        assert!(r.main.requests()[0].contains("TOPIC: Practice: sales"));
        assert_eq!(r.meetings.get("p").unwrap().status, "processing");
        // No model any more: the reason, and nothing changes.
        r.settings.update(&json!({ "ownKey": null }), Origin::Local);
        assert!(r.practice.write_feedback("p").unwrap_err().starts_with("Add your API key"));
    }

    /// An engine that is not ready before it is closed, and takes its time then, like one whose model is downloaded.
    struct SlowEngine(tokio::sync::Notify);

    #[async_trait::async_trait]
    impl TranscriptionSocket for SlowEngine {
        fn is_open(&self) -> bool {
            false
        }
        fn stereo(&self) -> bool {
            true
        }
        async fn connect(&self) -> Result<(), String> {
            self.0.notified().await;
            tokio::time::sleep(Duration::from_secs(20)).await;
            Err("stopped".into())
        }
        fn send_audio(&self, _pcm16: &[u8]) {}
        fn flush(&self) {}
        fn close(&self) {
            self.0.notify_one();
        }
    }

    #[tokio::test]
    async fn a_practice_can_be_given_up_while_the_speech_engine_starts() {
        for way in ["cancel", "End now", "the X"] {
            let create: CreateSocket = Arc::new(|_, _, _, _| Arc::new(SlowEngine(Default::default())));
            let r = rehearsal_with(vec![Reply::Text("Leaked?")], vec![Reply::Text("Leaked?")], QUICK, Some(create));
            let practice = r.practice.clone();
            let starting = tokio::spawn(async move { practice.start(input("sales", 3)).await });
            until("the engine", || r.session.status() == "connecting").await;
            assert!(r.is_at("preparing", 1));
            let began = std::time::Instant::now();
            match way {
                "cancel" => r.practice.cancel(),
                "End now" => r.practice.finish(),
                _ => drop(r.session.cancel()),
            }
            assert_eq!(starting.await.unwrap().unwrap_err(), "Cancelled.", "{way}");
            // The start answers before the session has ended.
            r.is_over().await;
            assert!(began.elapsed() < Duration::from_secs(10), "it does not wait for the engine");
            assert_eq!((r.practice.state()["phase"].as_str(), r.session.status().as_str()), (Some("idle"), "idle"), "{way}");
            assert_eq!(r.practice.state()["error"].as_str(), (way == "End now").then_some(NOTHING_SAID));
            assert!(r.main.requests().is_empty());
        }
    }

    #[tokio::test]
    async fn an_engine_that_does_not_start_is_the_error_of_the_start() {
        struct Broken;
        #[async_trait::async_trait]
        impl TranscriptionSocket for Broken {
            fn is_open(&self) -> bool {
                false
            }
            fn stereo(&self) -> bool {
                true
            }
            async fn connect(&self) -> Result<(), String> {
                Err("The speech model took too long to start.".into())
            }
            fn send_audio(&self, _pcm16: &[u8]) {}
            fn flush(&self) {}
            fn close(&self) {}
        }
        let r = rehearsal_with(vec![Reply::Text("Leaked?")], vec![Reply::Text("Leaked?")], QUICK, Some(Arc::new(|_, _, _, _| Arc::new(Broken))));
        assert_eq!(r.start(3).await.unwrap_err(), "The speech model took too long to start.");
        assert_eq!((r.practice.state()["phase"].as_str(), r.practice.state()["error"].clone()), (Some("idle"), Value::Null));
        assert!(r.main.requests().is_empty());
    }
}
