//! The one recording session (port of electron/services/session.ts): owns the transcript, the transcription engine,
//! reconnection and utterance detection. A practice conversation is the same session, but never becomes a meeting.
//! Events: "started" (a new session, not a resume), "stored" (the archive has the finished meeting), "state", "transcript" (TranscriptEvent),
//! "utterance" (Utterance), "named" (a sentence of the other side has a name now, see live_names.rs).

use crate::asr::history::SAMPLES_PER_MS;
use crate::asr_model::{AsrModel, RefineModels};
use crate::chat::{SessionView, Utterance};
use crate::deepgram::DeepgramSocket;
use crate::events::Events;
use crate::i18n::{t, tv};
use crate::live_names::LiveNames;
use crate::llm::relay_identity;
use crate::local_asr::LocalAsrSocket;
use crate::meeting_event;
use crate::meetings::{new_meeting_id, now_ms, Meeting, MeetingEvent, MeetingStore, Segment};
use crate::settings::SettingsStore;
use crate::speakers::name_in_a_request;
use crate::suggestions::TranscriptSource;
use crate::title::title_from_transcript;
use crate::transcription::{SocketEvent, SocketSink, TranscriptEvent, TranscriptionSocket, Voice};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

const MAX_RECONNECTS: u32 = 5;
/// An utterance is also closed when the speaker keeps talking this long without a pause.
const UTTERANCE_MAX_MS: f64 = 20_000.0;
const SETTLE_CHECK: Duration = Duration::from_millis(50);
/// Finish, and Quit with it, waits this long at most for the last sentence.
const FINISH_LIMIT: Duration = Duration::from_secs(3);
/// A sample of both sides: 16-bit left and right.
const SAMPLE_BYTES: usize = 4;
/// How much sound waits for an engine that is not ready, as 16 kHz stereo PCM16. The oldest goes first.
const MAX_EARLY_BYTES: usize = 60 * 16_000 * SAMPLE_BYTES;
/// A second model that arrives during a meeting waits this long at most for the end of a sentence.
const JOIN_LIMIT: Duration = Duration::from_secs(30);

pub type OnSound = Arc<dyn Fn(&str, &[u8]) + Send + Sync>;
pub type OnSoundEnd = Arc<dyn Fn(&str, bool) + Send + Sync>;
/// The last one says whether the engine should hand on what the other side sounds like.
pub type CreateSocket = Arc<dyn Fn(String, String, SocketSink, bool) -> Arc<dyn TranscriptionSocket> + Send + Sync>;

pub struct SessionDeps {
    pub settings: Arc<SettingsStore>,
    pub meetings: Arc<MeetingStore>,
    /// The on-device model; without it the session always uses the cloud.
    pub asr_model: Option<Arc<AsrModel>>,
    pub refine: Option<Arc<RefineModels>>,
    /// Whether the plan includes cloud transcription (Unlimited); otherwise the setting is ignored.
    pub cloud_transcription: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Completes the meeting right before the archive gets it. Finish waits for it.
    pub on_storing: Option<Arc<dyn Fn(Meeting) -> Meeting + Send + Sync>>,
    /// The archive has the meeting: everything that comes after it, such as the report, begins here. The next session can have
    /// begun by now.
    pub on_finished: Option<Arc<dyn Fn(&Meeting) + Send + Sync>>,
    /// Gets the id that the meeting would have had. The next session can have begun by now.
    pub on_discarded: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// A new meeting begins (not a resume, and no practice).
    pub on_started: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Gets a meeting's id and its sound, piece by piece in order: exactly the sound that moves the session's clock, so
    /// nothing of a pause and nothing of a practice. After Finish or Discard has begun nothing more comes.
    /// It may only hand the sound on, for example to a thread that writes it, and must not call the session. Whoever is
    /// next waits for it without a limit: the capture, a change of the engine, Finish, Discard, Quit and a log out.
    pub on_sound: Option<OnSound>,
    /// Nothing more of this meeting's sound comes. True when it goes into the archive now, false when it never becomes a
    /// meeting: discarded, nothing was said, or its first engine did not start. The rules of `on_sound` hold here too.
    pub on_sound_end: Option<OnSoundEnd>,
    /// Recognises the saved people on the other side.
    pub names: Option<Arc<LiveNames>>,
    /// Injectable for tests.
    pub create_socket: Option<CreateSocket>,
}

/// A recognised sentence of the other side.
struct Named {
    from: f64,
    /// The id of the saved person.
    saved: String,
    name: String,
}

#[derive(Default)]
struct State {
    status: String,
    started_at: Option<f64>,
    /// The meeting's id in the archive. A copy that is made before the end has it too.
    meeting_id: String,
    /// The event of the calendar that the meeting is for, as soon as it is known. No request has anything of it.
    event: Option<MeetingEvent>,
    /// The finished meeting, until the archive has it.
    storing: Option<Meeting>,
    notice: Option<String>,
    socket: Option<Arc<dyn TranscriptionSocket>>,
    /// Counts the sessions. Whoever waits, for an engine or a timer, sees by it that its own session is over.
    session: u64,
    /// Bumped for every engine opened: events from an older one are ignored.
    generation: u64,
    /// The engine, by its generation, whose text is late.
    late: Option<u64>,
    reconnects: u32,
    reconnect_pending: bool,
    segments: Vec<Segment>,
    /// Who of the other side was recognised, by where their sentence begins. A sentence can come after its name. They are
    /// guesses, and go with the end of the session: the people of the whole meeting are found after it.
    names: Vec<Named>,
    /// What the last practice has heard, once another session has begun. Whoever runs a practice may read it late.
    practised: Vec<Segment>,
    pending: HashMap<String, Vec<Segment>>,
    last_utterance: Option<Utterance>,
    /// The last utterance that was not the user's own (an engine without channels counts as the other side).
    last_other: Option<Utterance>,
    /// False when only the microphone is captured: then the user's own words are all there is to answer.
    hears_other_side: bool,
    /// "Keep meetings on this computer" was on at some moment of this session. Kept after it ends.
    private: bool,
    /// The user rehearses: no meeting, and nothing of it in a request. Kept after it ends, until the next start.
    practice: bool,
    /// The engine gets silence instead of what is captured.
    muted: bool,
    /// The sides whose last words were live ones, so that their sentence is still open.
    open_sentences: HashSet<String>,
    last_words_at: Option<Instant>,
    /// Something was said in this session, so discarding it loses words.
    heard: bool,
    /// Finish or Discard has begun; the status is not "idle" yet.
    ending: bool,
    engine_key: String,
    /// The engine is not ready yet, or has not got all of `early`.
    opening: bool,
    /// The sound that came while there was no engine to hear it, in the pieces in which it came.
    early: VecDeque<Vec<u8>>,
    /// Some of it is on its way into the engine right now.
    handing_over: bool,
    /// The session's clock: how many samples it has heard. It stands still in a pause.
    clock: u64,
    /// What the clock said at the first sample that this engine was given. The engine counts from there.
    engine_began: Option<u64>,
}

impl State {
    /// For chat and suggestions. The saved meeting still takes the words the engine hands on while the session ends.
    fn over(&self) -> bool {
        self.status == "idle" || self.ending
    }

    /// Finish waits for the last sentence. Nothing but Discard works any more.
    fn finishing(&self) -> bool {
        self.ending && self.status != "idle"
    }

    /// This very session has not ended.
    fn runs(&self, session: u64) -> bool {
        self.session == session && !self.over()
    }

    /// This very session is there, also while it ends.
    fn is_there(&self, session: u64) -> bool {
        self.session == session && self.status != "idle"
    }

    /// No request may carry the words of this session.
    fn withheld(&self) -> bool {
        self.practice || (self.over() && self.private)
    }

    /// Somebody is in the middle of a sentence, also when there are no words of it yet.
    fn somebody_speaks(&self) -> bool {
        !self.open_sentences.is_empty() || self.socket.as_ref().is_some_and(|s| s.hears_speech())
    }

    /// Keeps sound for the next engine.
    fn keep_early(&mut self, pcm16: Vec<u8>) {
        self.early.push_back(pcm16);
        while self.early.iter().map(Vec::len).sum::<usize>() > MAX_EARLY_BYTES {
            self.early.pop_front();
        }
    }

    /// How far the clock was before the sound that still waits for an engine.
    fn clock_before_early(&self) -> u64 {
        self.clock - (self.early.iter().map(Vec::len).sum::<usize>() / SAMPLE_BYTES) as u64
    }

    /// The session's clock at a moment that the engine names, in ms.
    fn place(&self, at: f64) -> f64 {
        let ms = |samples: u64| (samples / SAMPLES_PER_MS as u64) as f64;
        let given = self.clock_before_early();
        (ms(self.engine_began.unwrap_or(given)) + at).min(ms(given))
    }

    fn name_of(&self, s: &Segment) -> Option<&str> {
        let from = s.from.filter(|_| s.channel.as_deref() == Some("them"))?;
        self.names.iter().find(|named| named.from == from).map(|named| named.name.as_str())
    }

    /// The number of the other side's sentence that begins at this moment.
    fn place_of(&self, from: f64) -> Option<usize> {
        self.segments.iter().rposition(|s| s.channel.as_deref() == Some("them") && s.from == Some(from))
    }

    /// For the page, when both are there: the sentence that begins at this moment, and its name. The question mark says that
    /// nobody has confirmed it.
    fn named(&self, from: f64) -> Option<Value> {
        let seg = self.place_of(from)?;
        self.name_of(&self.segments[seg]).map(|name| json!({ "seg": seg, "from": from, "name": format!("{name}?") }))
    }

    /// The transcript for a request. Its instructions speak of "Them", so a name stands beside that.
    fn for_requests(&self, segments: &[Segment]) -> String {
        let with_name = |s: &Segment| Some(format!("Them ({})", name_in_a_request(self.name_of(s)?)?));
        in_turns(segments, |s| with_name(s).or_else(|| segment_label(s)))
    }

    /// The event with its times on the session's clock. No sentence ends after the sound that its engine was given: some
    /// engines add silence. The lines of one side follow each other, so one that ends before it begins, or begins in the
    /// line before it, has wrong times. It is better off without any.
    fn on_the_clock(&self, event: TranscriptEvent) -> TranscriptEvent {
        let (Some(from), Some(to)) = (event.from, event.to) else { return TranscriptEvent { from: None, to: None, ..event } };
        let (from, to) = (self.place(from), self.place(to));
        let before = self.segments.iter().rev().filter(|s| s.channel == event.channel).find_map(|s| s.to).unwrap_or(0.0);
        if before <= from && from <= to {
            return TranscriptEvent { from: Some(from), to: Some(to), ..event };
        }
        crate::warn!("session", "a line from {from} to {to} ms, after one that ends at {before} ms, is kept without its times");
        TranscriptEvent { from: None, to: None, ..event }
    }

    /// Whose sound is handed on. Nobody's in a practice.
    fn meeting_with_sound(&self) -> Option<String> {
        (!self.practice).then(|| self.meeting_id.clone())
    }

    /// While an engine starts, a meeting's sound waits for it. A practice begins with its first question.
    fn takes_sound(&self) -> bool {
        (self.status == "recording" || (self.status == "connecting" && !self.practice)) && !self.ending
    }

    /// `practice` alone also holds after the practice has ended.
    fn practising(&self) -> bool {
        self.practice && self.status != "idle"
    }
}

/// What to do when an engine does not open.
#[derive(Clone, Copy, PartialEq)]
enum OnFailure {
    /// The first engine of a session: nothing was heard yet, so the session is over.
    End,
    /// The user can press Resume again, or Finish.
    Pause,
    Reconnect,
}

/// How the opening of an engine went.
enum Opened {
    Ready,
    Failed(String),
    /// The session has ended, or another engine took this one's place. Nothing was changed.
    Superseded,
}

/// The session that has begun and is not over yet, for the questions on the screen (asks.rs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoingOn {
    pub number: u64,
    pub practice: bool,
    /// Finish waits for the last sentence. Until that is stored no other session can begin.
    pub ending: bool,
}

/// What the picture of a meeting hangs on (screen_recorder.rs).
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    /// Its id in the archive.
    pub meeting: String,
    /// Where the clock is, in ms.
    pub ms: u64,
    /// Sound is taken now: not in a pause, and not after Finish or Discard has begun.
    pub runs: bool,
}

/// How a start went, when the engine did not fail.
enum Begun {
    Running,
    /// Another session was running, and goes on.
    Busy { practice: bool },
    /// It was ended before its engine was ready.
    Ended,
}

pub struct RecordingSession {
    deps: SessionDeps,
    state: Mutex<State>,
    /// Held while a piece of sound is on its way to the engine and to `on_sound`, so that two captures at once keep the
    /// order of the clock. Never taken while `state` is held.
    sound: Mutex<()>,
    /// Held by the Finish that runs until its meeting is stored, so that another one, such as that of Quit, waits.
    finish: tokio::sync::Mutex<()>,
    me: Mutex<Weak<RecordingSession>>,
    pub events: Events,
}

/// Who said a segment: You or Them when the channel is known, else the diarized speaker.
pub fn segment_label(s: &Segment) -> Option<String> {
    match (&s.channel, s.speaker) {
        (Some(c), _) if c == "you" => Some("You".to_string()),
        (Some(c), _) if c == "them" => Some("Them".to_string()),
        (_, Some(n)) => Some(format!("Speaker {}", n + 1)),
        _ => None,
    }
}

/// Join segments, prefixing a speaker label (You / Them, or the diarized speaker) whenever it changes.
pub fn format_transcript(segments: &[Segment]) -> String {
    in_turns(segments, segment_label)
}

fn in_turns(segments: &[Segment], label_of: impl Fn(&Segment) -> Option<String>) -> String {
    let labelled = segments.iter().any(|s| s.channel.is_some() || s.speaker.is_some());
    if !labelled {
        return segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
    }
    let mut lines: Vec<String> = vec![];
    let mut current: Option<String> = None;
    for s in segments {
        let label = label_of(s).unwrap_or_else(|| "Unknown".to_string());
        if current.as_ref() != Some(&label) {
            lines.push(format!("{label}: {}", s.text));
            current = Some(label);
        } else if let Some(last) = lines.last_mut() {
            last.push(' ');
            last.push_str(&s.text);
        }
    }
    lines.join("\n")
}

/// The segments of the last `minutes`, counted back from the newest one, and further back until they hold
/// `min_chars` characters. Segments stay whole.
pub fn recent_segments(segments: &[Segment], minutes: u32, min_chars: usize) -> &[Segment] {
    let Some(last) = segments.last() else { return segments };
    let from = last.timestamp - f64::from(minutes) * 60_000.0;
    let mut start = segments.partition_point(|s| s.timestamp < from);
    let mut chars: usize = segments[start..].iter().map(|s| s.text.chars().count()).sum();
    while start > 0 && chars < min_chars {
        start -= 1;
        chars += segments[start].text.chars().count();
    }
    &segments[start..]
}

/// Sound for an engine, in the form that it takes.
fn hear(engine: &dyn TranscriptionSocket, pcm16: &[u8]) {
    if engine.stereo() {
        engine.send_audio(pcm16);
    } else {
        engine.send_audio(&downmix(pcm16));
    }
}

/// Stereo PCM16 (interleaved) to mono by averaging, for engines that take one stream (Deepgram).
pub fn downmix(stereo: &[u8]) -> Vec<u8> {
    stereo
        .chunks_exact(4)
        .flat_map(|f| {
            let l = i16::from_le_bytes([f[0], f[1]]) as i32;
            let r = i16::from_le_bytes([f[2], f[3]]) as i32;
            (((l + r) >> 1) as i16).to_le_bytes()
        })
        .collect()
}

impl RecordingSession {
    pub fn new(deps: SessionDeps) -> Arc<RecordingSession> {
        let s = Arc::new(RecordingSession { deps, state: Mutex::new(State { status: "idle".into(), ..Default::default() }), sound: Default::default(), finish: Default::default(), me: Mutex::new(Weak::new()), events: Events::default() });
        *s.me.lock().unwrap() = Arc::downgrade(&s);
        if let Some(names) = &s.deps.names {
            let me = Arc::downgrade(&s);
            names.on_change(move || {
                if let Some(me) = me.upgrade() {
                    me.names_changed();
                }
            });
        }
        s
    }

    fn arc(&self) -> Option<Arc<RecordingSession>> {
        self.me.lock().unwrap().upgrade()
    }

    pub fn status(&self) -> String {
        self.state.lock().unwrap().status.clone()
    }

    pub fn state(&self) -> Value {
        let s = self.deps.settings.get();
        let st = self.state.lock().unwrap();
        let practice = st.practising();
        json!({
            "status": st.status, "startedAt": st.started_at, "notice": st.notice,
            "connected": st.socket.as_ref().map_or(false, |x| x.is_open()),
            "audioSource": if practice { "microphone" } else { s.audio_source.as_str() }, "audioDeviceId": s.audio_device_id,
            "practice": practice, "finishing": st.finishing(), "heard": st.heard
        })
    }

    /// For the page, a recognised name with its question mark.
    pub fn transcript(&self) -> String {
        let st = self.state.lock().unwrap();
        in_turns(&st.segments, |s| st.name_of(s).map(|name| format!("{name}?")).or_else(|| segment_label(s)))
    }

    /// The transcript that goes along with AI requests: none of a practice, and none once a private session is over.
    fn transcript_for_requests(&self) -> String {
        let st = self.state.lock().unwrap();
        if st.withheld() { String::new() } else { st.for_requests(&st.segments) }
    }

    /// The same, only the last `minutes` of it (see recent_segments).
    fn recent_for_requests(&self, minutes: u32, min_chars: usize) -> String {
        let st = self.state.lock().unwrap();
        if st.withheld() { String::new() } else { st.for_requests(recent_segments(&st.segments, minutes, min_chars)) }
    }

    /// What the Answer button answers: the last thing the other side said, or the user's own last words when the
    /// other side is not captured. Nothing of a practice, and nothing once a private session is over.
    pub fn last_to_answer(&self) -> Option<Utterance> {
        let st = self.state.lock().unwrap();
        if st.withheld() {
            return None;
        }
        if st.hears_other_side { st.last_other.clone() } else { st.last_utterance.clone() }
    }

    /// Set from what audio capture could open (system audio can fail on Linux and on older macOS).
    pub fn set_hears_other_side(&self, hears: bool) {
        self.state.lock().unwrap().hears_other_side = hears;
    }

    /// Whether the current session, or the last one until the next start, is private.
    pub fn is_private(&self) -> bool {
        self.state.lock().unwrap().private
    }

    /// Settings changed: a running session becomes private when the switch is on, and never goes back.
    /// True when this call made it private.
    pub fn sync_privacy(&self) -> bool {
        let keep_local = self.deps.settings.get().keep_meetings_local;
        let mut st = self.state.lock().unwrap();
        let turned = st.status != "idle" && keep_local && !st.private;
        st.private |= turned;
        turned
    }

    /// For chat and suggestions: None while a session runs, and once it is over, whether it is private. A session that
    /// Finish still waits for is over, and can still turn private.
    pub fn ended(&self) -> Option<bool> {
        let st = self.state.lock().unwrap();
        st.over().then_some(st.private)
    }

    /// The number of the newest session, and whether it is over, read at once.
    pub fn newest_is_over(&self) -> (u64, bool) {
        let st = self.state.lock().unwrap();
        (st.session, st.over())
    }

    /// None when no session is there.
    pub fn going_on(&self) -> Option<GoingOn> {
        let st = self.state.lock().unwrap();
        (st.status != "idle").then_some(GoingOn { number: st.session, practice: st.practice, ending: st.ending })
    }

    /// The meeting that is there, and its clock. A practice is none.
    pub fn heard(&self) -> Option<Heard> {
        let st = self.state.lock().unwrap();
        let there = st.status != "idle" && !st.practice;
        there.then(|| Heard { meeting: st.meeting_id.clone(), ms: st.clock / SAMPLES_PER_MS as u64, runs: st.takes_sound() })
    }

    /// The meeting that the last session became is deleted, and nothing of it goes along with a request any more. False when
    /// it was another one's.
    pub fn forget(&self, meeting: &str) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.meeting_id != meeting || st.status != "idle" {
            return false;
        }
        st.segments.clear();
        st.pending.clear();
        (st.last_utterance, st.last_other) = (None, None);
        true
    }

    /// The event of the calendar that this session is for. It can come late, so `session` is the one that it was looked for. True
    /// when the meeting has it: not when that session is over, and not in a practice.
    pub fn set_event(&self, session: u64, event: MeetingEvent) -> bool {
        let mut st = self.state.lock().unwrap();
        let takes = st.is_there(session) && !st.practice;
        if takes {
            st.event = Some(event);
        }
        takes
    }

    /// Whether the current session, or the last one until the next start, is a practice.
    pub fn is_practice(&self) -> bool {
        self.state.lock().unwrap().practice
    }

    pub async fn start(&self) -> Result<Value, String> {
        self.begin(false).await?;
        Ok(self.state())
    }

    /// Records a practice conversation: the microphone only, for the caller to read with `practised_from`. It ends
    /// with `end_practice`.
    pub async fn start_practice(&self) -> Result<(), String> {
        match self.begin(true).await? {
            Begun::Running => Ok(()),
            Begun::Busy { practice: true } => Err(t("Finish the current practice first.")),
            Begun::Busy { practice: false } => Err(t("Finish the current meeting first.")),
            Begun::Ended => Err(t("Cancelled.")),
        }
    }

    async fn begin(&self, practice: bool) -> Result<Begun, String> {
        let session = {
            let mut st = self.state.lock().unwrap();
            if st.status != "idle" {
                return Ok(Begun::Busy { practice: st.practice });
            }
            // Taken in the same step, so of two starts at once only one goes on, and a practice stays one.
            st.status = "connecting".into();
            st.session += 1;
            if st.practice {
                st.practised = std::mem::take(&mut st.segments);
            }
            st.practice = practice;
            st.muted = false;
            st.open_sentences.clear();
            st.last_words_at = None;
            st.heard = false;
            st.segments.clear();
            st.names.clear();
            st.pending.clear();
            st.last_utterance = None;
            st.last_other = None;
            st.early.clear();
            st.clock = 0;
            st.hears_other_side = true;
            st.private = false;
            st.ending = false;
            st.reconnects = 0;
            st.notice = None;
            let now = now_ms();
            st.started_at = Some(now);
            st.meeting_id = new_meeting_id(now);
            st.event = None;
            st.session
        };
        if let (Some(f), false) = (&self.deps.on_started, practice) {
            f();
        }
        self.events.emit("started", &Value::Null);
        self.emit_state();
        self.sync_privacy();
        match self.open_socket(session, OnFailure::End).await {
            Opened::Ready => Ok(Begun::Running),
            Opened::Failed(e) => Err(e),
            Opened::Superseded if self.state.lock().unwrap().runs(session) => Ok(Begun::Running),
            Opened::Superseded => Ok(Begun::Ended),
        }
    }

    pub fn pause(&self) -> Value {
        {
            let mut st = self.state.lock().unwrap();
            if st.status != "recording" || st.ending || st.practice {
                drop(st);
                return self.state();
            }
            st.status = "paused".into();
            st.notice = None;
        }
        self.emit_state();
        self.state()
    }

    pub fn resume(&self) -> Value {
        let (open, session) = {
            let mut st = self.state.lock().unwrap();
            if st.status != "paused" || st.ending || st.practice {
                drop(st);
                return self.state();
            }
            let open = st.socket.as_ref().map_or(false, |s| s.is_open());
            st.status = if open { "recording" } else { "connecting" }.into();
            st.notice = None;
            (open, st.session)
        };
        self.emit_state();
        if !open {
            if let Some(me) = self.arc() {
                tauri::async_runtime::spawn(async move { me.open_socket(session, OnFailure::Pause).await });
            }
        }
        self.state()
    }

    /// While muted the engine hears silence, which also makes it finish the sentence before. Only in a practice, so
    /// that a late call cannot silence a meeting.
    pub fn set_muted(&self, muted: bool) {
        let mut st = self.state.lock().unwrap();
        if st.practising() {
            st.muted = muted;
        }
    }

    /// Capture delivers 16 kHz stereo PCM16: left = microphone (you), right = system audio (them). While an engine
    /// starts, the sound waits for it. Nothing said before the first question of a practice counts.
    pub fn send_audio(&self, pcm16: &[u8]) {
        // Whole samples only, so that everybody who gets the sound counts the same.
        let pcm16 = &pcm16[..pcm16.len() - pcm16.len() % SAMPLE_BYTES];
        let _turn = self.sound_turn();
        let (ready, muted, meeting) = {
            let mut st = self.state.lock().unwrap();
            if !st.takes_sound() {
                return;
            }
            let ready = st.socket.clone().filter(|s| s.is_open() && !st.opening);
            if ready.is_some() {
                let clock = st.clock;
                st.engine_began.get_or_insert(clock);
            } else {
                let sound = if st.muted { vec![0; pcm16.len()] } else { pcm16.to_vec() };
                st.keep_early(sound);
            }
            st.clock += (pcm16.len() / SAMPLE_BYTES) as u64;
            (ready, st.muted, st.meeting_with_sound())
        };
        if let (Some(on_sound), Some(meeting)) = (&self.deps.on_sound, meeting) {
            on_sound(&meeting, pcm16);
        }
        if let Some(engine) = ready {
            if muted { hear(&*engine, &vec![0; pcm16.len()]) } else { hear(&*engine, pcm16) }
        }
    }

    /// The lock guards no data, so somebody who panicked under it does no harm to the sound after.
    fn sound_turn(&self) -> MutexGuard<'_, ()> {
        self.sound.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives a new engine the sound that has waited for it. What comes in meanwhile waits behind it, until nothing is left.
    fn hear_early(&self, session: u64, socket: &Arc<dyn TranscriptionSocket>) {
        loop {
            let early = {
                let mut st = self.state.lock().unwrap();
                st.handing_over = false;
                if !st.runs(session) || !st.socket.as_ref().is_some_and(|s| Arc::ptr_eq(s, socket)) {
                    return;
                }
                if st.early.is_empty() {
                    st.opening = false;
                    return;
                }
                st.handing_over = true;
                let began = st.clock_before_early();
                st.engine_began.get_or_insert(began);
                std::mem::take(&mut st.early)
            };
            early.iter().for_each(|pcm16| hear(&**socket, pcm16));
        }
    }

    // Two ends of one session can meet: the X, Finish, Quit, and the practice that is over by itself. The next session
    // can begin as soon as one of them is through, so every step below looks again whether its own session is there.

    /// The first step of Finish and Discard: from here on chat hears nothing more, and no request can read a private
    /// session's transcript. Lasts until the status is "idle". False when this session is over.
    fn begin_ending(&self, session: u64) -> bool {
        self.sync_privacy();
        let there = {
            let mut st = self.state.lock().unwrap();
            let there = st.is_there(session);
            st.ending |= there;
            there
        };
        // The last sound may still be on its way.
        drop(self.sound_turn());
        there
    }

    /// The engine of this session. None when the session is over.
    fn engine_of(&self, session: u64) -> Option<Arc<dyn TranscriptionSocket>> {
        let st = self.state.lock().unwrap();
        st.socket.clone().filter(|_| st.is_there(session))
    }

    /// Everything that the engine still has: the sentences in their second pass, and then the words that are still being
    /// spoken. Only when the session ends now, because the engine gives nothing more after it.
    fn take_last_words(&self, session: u64) {
        if let Some(s) = self.engine_of(session) {
            s.flush();
            s.hand_on_live();
        }
    }

    /// The last step of Finish and Discard, taken at once: the session is over, and its engine is closed. `storing` is
    /// the meeting that goes into the archive now. True for the one call that ended it.
    fn end(&self, session: u64, keep_words: bool, storing: Option<Meeting>) -> bool {
        let kept = storing.is_some();
        let (socket, meeting) = {
            let mut st = self.state.lock().unwrap();
            if !st.is_there(session) {
                return false;
            }
            st.status = "idle".into();
            st.ending = false;
            st.started_at = None;
            st.notice = None;
            st.early.clear();
            st.generation += 1;
            st.reconnect_pending = false;
            st.names.clear();
            st.storing = storing;
            if !keep_words {
                st.segments.clear();
                st.pending.clear();
            }
            (st.socket.take(), st.meeting_with_sound())
        };
        self.sound_has_ended(meeting, kept);
        if let Some(s) = socket {
            s.close();
        }
        self.emit_state();
        true
    }

    fn sound_has_ended(&self, meeting: Option<String>, kept: bool) {
        // The last piece may still be on its way.
        drop(self.sound_turn());
        if let (Some(f), Some(meeting)) = (&self.deps.on_sound_end, meeting) {
            f(&meeting, kept);
        }
    }

    /// The number of the practice that runs now.
    pub fn running_practice(&self) -> Option<u64> {
        let st = self.state.lock().unwrap();
        st.practising().then_some(st.session)
    }

    /// `take_last_words` for a practice whose last answer is over. Nothing when no practice is running.
    pub fn take_last_words_of_practice(&self) {
        if let Some(session) = self.running_practice() {
            self.take_last_words(session);
        }
    }

    /// Stop and save. Speech after this call is not recorded; the last sentence is finished, for FINISH_LIMIT at most.
    /// None when nothing was transcribed, for a practice, which only ends, and when the session is discarded or already
    /// saved by another call. Every call returns only when there is nothing left to save.
    pub async fn finish(&self) -> Option<Meeting> {
        let (session, practice) = self.newest();
        let _saving = self.finish.lock().await;
        if practice {
            self.end_this_practice(session);
            return None;
        }
        let pressed = Instant::now();
        // An engine that is about to be ready still gets the sound that waits for it.
        while self.waits_for_engine(session) && pressed.elapsed() < FINISH_LIMIT / 2 {
            tokio::time::sleep(SETTLE_CHECK).await;
        }
        if !self.begin_ending(session) {
            return None;
        }
        self.emit_state();
        if let Some(s) = self.engine_of(session) {
            s.finish_speech(FINISH_LIMIT.saturating_sub(pressed.elapsed())).await;
        }
        self.take_last_words(session);
        self.sync_privacy(); // the switch may have been turned on since
        let meeting = self.to_meeting(now_ms());
        if !self.end(session, true, meeting.clone()) {
            return None; // discarded meanwhile
        }
        let mut saved = meeting?;
        // Private: never synced, and only the private model may read it. Without one it stays as it is.
        let local = saved.is_local_only();
        if local {
            saved.status = "completed".into();
        }
        let complete = |m: Meeting| self.deps.on_storing.as_ref().map_or_else(|| m.clone(), |f| f(m.clone()));
        self.deps.meetings.save(complete(saved.clone()), false);
        self.state.lock().unwrap().storing = None;
        self.events.emit("stored", &Value::Null);
        if let Some(f) = &self.deps.on_finished {
            f(&saved);
        }
        Some(saved)
    }

    fn waits_for_engine(&self, session: u64) -> bool {
        let st = self.state.lock().unwrap();
        st.runs(session) && st.opening && (st.handing_over || !st.early.is_empty())
    }

    /// The session that runs, or the last one: its number, and whether it is a practice.
    fn newest(&self) -> (u64, bool) {
        let st = self.state.lock().unwrap();
        (st.session, st.practice)
    }

    /// The engine that is there now is far behind the sound. What it has not written when the meeting is finished is missing.
    pub fn is_late(&self) -> bool {
        let st = self.state.lock().unwrap();
        !st.over() && st.late == Some(st.generation) && st.socket.as_ref().is_some_and(|s| s.is_open())
    }

    /// The meeting so far, until the archive has it. The text file and the copy for the next start are written from it
    /// every minute.
    pub fn draft(&self) -> Option<Meeting> {
        {
            let st = self.state.lock().unwrap();
            if st.status == "idle" || st.storing.is_some() {
                return st.storing.clone();
            }
        }
        self.to_meeting(now_ms())
    }

    /// Discard. Changes nothing when the session is over.
    pub fn cancel(&self) -> Value {
        let (session, practice) = self.newest();
        if practice {
            // Its words go only after everybody has heard of the end: whoever runs the practice may keep them.
            if self.end_this_practice(session) {
                let mut st = self.state.lock().unwrap();
                if st.session == session {
                    st.segments.clear();
                    st.pending.clear();
                }
            }
        } else if self.begin_ending(session) {
            let id = self.state.lock().unwrap().meeting_id.clone();
            if let (true, Some(f)) = (self.end(session, false, None), &self.deps.on_discarded) {
                f(&id);
            }
        }
        self.state()
    }

    /// Ends a practice like Discard, but what was said stays readable until the next practice. Does nothing when no
    /// practice is running: a meeting may have begun since.
    pub fn end_practice(&self) {
        if let Some(session) = self.running_practice() {
            self.end_this_practice(session);
        }
    }

    fn end_this_practice(&self, session: u64) -> bool {
        if !self.begin_ending(session) {
            return false;
        }
        self.take_last_words(session);
        self.end(session, true, None)
    }

    /// How many finished pieces of speech there are, to read later ones of a practice with `practised_from`.
    pub fn segment_count(&self) -> usize {
        self.state.lock().unwrap().segments.len()
    }

    /// What the practice that runs, or the last one, has heard. Also when a meeting has begun since.
    pub fn practised_from(&self, from: usize) -> Vec<Segment> {
        let st = self.state.lock().unwrap();
        let heard = if st.practice { &st.segments } else { &st.practised };
        heard.get(from..).unwrap_or_default().to_vec()
    }

    /// Waits until the speaker in a practice is done: no sentence is open, also none that has no words yet, and nothing
    /// came in for `quiet`, counted from this call or from the last words after it. Waits at most `max`. The engine then
    /// hands on what it still works on. Returns at once when the practice is over.
    pub async fn settle(&self, quiet: Duration, max: Duration) {
        let Some(session) = self.running_practice() else { return };
        let called = Instant::now();
        loop {
            let (over, open, since) = {
                let st = self.state.lock().unwrap();
                (!st.is_there(session), st.somebody_speaks(), st.last_words_at.map_or(called, |at| at.max(called)))
            };
            if over {
                return;
            }
            if called.elapsed() >= max || (!open && since.elapsed() >= quiet) {
                break;
            }
            tokio::time::sleep(SETTLE_CHECK).await;
        }
        if let Some(s) = self.engine_of(session) {
            s.flush();
        }
    }

    /// `settle` after the last answer of a practice. The engine is told that no more speech comes, so it finishes the
    /// last sentence with its second pass, and hears nothing after this.
    pub async fn settle_for_good(&self, quiet: Duration, max: Duration) {
        let engine = self.running_practice().and_then(|session| self.engine_of(session));
        let finish = async {
            if let Some(s) = engine {
                s.finish_speech(max).await;
            }
        };
        tokio::join!(finish, self.settle(quiet, max));
    }

    /// Settings changed: when the meeting language (or the engine) differs from the running engine's, it reopens.
    pub fn sync_engine(&self) {
        let session = {
            let st = self.state.lock().unwrap();
            if st.status != "recording" && st.status != "paused" {
                return;
            }
            if st.opening || st.reconnect_pending || self.engine_choice().2 == st.engine_key {
                return;
            }
            st.session
        };
        let Some(me) = self.arc() else { return };
        tauri::async_runtime::spawn(async move { me.open_socket(session, OnFailure::Reconnect).await });
    }

    /// The second model of the meeting language has just arrived. A session that began without it gets it between two
    /// sentences.
    pub async fn second_model_arrived(&self) {
        let (session, _) = self.newest();
        let asked = Instant::now();
        loop {
            {
                let st = self.state.lock().unwrap();
                if !st.runs(session) {
                    return;
                }
                if !st.somebody_speaks() || asked.elapsed() >= JOIN_LIMIT {
                    break;
                }
            }
            tokio::time::sleep(SETTLE_CHECK).await;
        }
        self.sync_engine();
    }

    /// None for a practice: this is the only way into the archive and the text file.
    fn to_meeting(&self, end: f64) -> Option<Meeting> {
        let st = self.state.lock().unwrap();
        if st.practice || st.segments.is_empty() {
            return None;
        }
        let start = st.started_at.unwrap_or(end);
        let segments = st.segments.clone();
        let text = segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
        let mut meeting = Meeting {
            id: st.meeting_id.clone(),
            title: title_from_transcript(&text),
            start_time: start,
            end_time: end,
            duration: end - start,
            full_transcript_text: format_transcript(&segments),
            transcript: segments,
            language: self.deps.settings.get().audio_language,
            status: "processing".into(),
            local_only: st.private.then_some(true),
            created_at: end,
            updated_at: end,
            ..Default::default()
        };
        meeting_event::put(&mut meeting, st.event.clone());
        Some(meeting)
    }

    /// The engine and meeting language the settings ask for now: (asr locale or deepgram code, local, key). The key is
    /// another one when the second model is ready, so that an engine without it is replaced.
    fn engine_choice(&self) -> (String, bool, String) {
        let s = self.deps.settings.get();
        let language = crate::shared::language(&s.audio_language);
        // Cloud transcription is part of Unlimited; on any other plan (or with only an own key) it stays here.
        let cloud_allowed = (self.deps.cloud_transcription)() && !(s.own_key.is_some() && s.cloud.is_none());
        let local = self.deps.asr_model.is_some() && (s.transcription_engine == "local" || !cloud_allowed || s.keep_meetings_local);
        let second = local && self.deps.refine.as_ref().is_some_and(|models| models.is_ready(&language.code));
        let key = format!("{}:{}{}", language.code, if local { "local" } else { "cloud" }, if second { ":second" } else { "" });
        (if local { language.asr.clone() } else { language.deepgram.clone() }, local, key)
    }

    /// Opens an engine for this session, in place of the one it has, and brings the session to what follows from it.
    async fn open_socket(&self, session: u64, on_failure: OnFailure) -> Opened {
        let Some(me) = self.arc() else { return Opened::Superseded };
        let (language, local, key) = self.engine_choice();
        let code = crate::shared::language(&self.deps.settings.get().audio_language).code.clone();
        // The engine before this one may be in the middle of a sentence. It says what it has heard of it, and what is said
        // meanwhile waits for the next one. A dead engine leaves the words that it had.
        let old = {
            let mut st = self.state.lock().unwrap();
            let old = st.socket.clone().filter(|s| s.is_open() && st.runs(session));
            st.opening |= old.is_some();
            old
        };
        if let Some(old) = old {
            // Sound that was meant for it may still be on its way.
            drop(self.sound_turn());
            old.finish_speech(FINISH_LIMIT).await;
        }
        self.take_last_words(session);
        let generation = {
            let mut st = self.state.lock().unwrap();
            if !st.runs(session) {
                return Opened::Superseded;
            }
            if let Some(old) = st.socket.take() {
                old.close();
            }
            st.generation += 1;
            // A reconnect that still waits was for the engine before this one.
            st.reconnect_pending = false;
            // That engine can no longer finish them.
            st.open_sentences.clear();
            st.engine_began = None;
            // Words heard in one language don't start an utterance together with those in another.
            let spoken = |key: &str| key.split(':').next().map(String::from);
            if spoken(&st.engine_key) != spoken(&key) {
                st.pending.clear();
            }
            st.generation
        };
        let weak = Arc::downgrade(&me);
        let sink: SocketSink = Arc::new(move |event| {
            if let Some(me) = weak.upgrade() {
                me.on_socket_event(generation, event);
            }
        });
        let voices = self.deps.names.as_ref().is_some_and(|names| names.is_wanted()) && !self.is_practice();
        let socket: Arc<dyn TranscriptionSocket> = match &self.deps.create_socket {
            Some(create) => create(self.deps.settings.device_id(), language, sink, voices),
            None if local => Arc::new(LocalAsrSocket::new(language, self.deps.asr_model.clone().unwrap(), self.deps.refine.as_ref().and_then(|r| r.for_language(&code)), voices, sink)),
            None => Arc::new(DeepgramSocket::new(self.deps.settings.device_id(), language, relay_identity(&self.deps.settings), sink)),
        };
        {
            let mut st = self.state.lock().unwrap();
            if st.generation != generation {
                return Opened::Superseded;
            }
            st.socket = Some(socket.clone());
            st.engine_key = key;
            st.opening = true;
        }
        let result = socket.connect().await;
        let mut never_began = None;
        let (opened, generation) = {
            let mut st = self.state.lock().unwrap();
            if st.generation != generation || !st.runs(session) {
                (Opened::Superseded, generation)
            } else {
                match result {
                    Ok(()) => {
                        st.reconnects = 0;
                        st.notice = None;
                        if st.status == "connecting" {
                            st.status = "recording".into();
                        }
                        (Opened::Ready, generation)
                    }
                    Err(e) => {
                        st.opening = false;
                        st.socket = None;
                        // What this engine still reports, such as its end, counts no more.
                        st.generation += 1;
                        st.reconnect_pending = false;
                        if on_failure != OnFailure::Reconnect {
                            st.status = if on_failure == OnFailure::End { "idle" } else { "paused" }.into();
                            st.notice = Some(e.clone());
                        }
                        if on_failure == OnFailure::End {
                            st.started_at = None;
                            never_began = st.meeting_with_sound();
                        }
                        (Opened::Failed(e), st.generation)
                    }
                }
            }
        };
        match &opened {
            Opened::Ready => {
                self.hear_early(session, &socket);
                self.emit_state();
                // The meeting language may have changed while the engine started (the model downloads on first use).
                self.sync_engine();
            }
            Opened::Failed(e) => {
                crate::warn!("session", "could not open the speech engine: {e}");
                self.sound_has_ended(never_began, false);
                socket.close();
                self.emit_state();
                if on_failure == OnFailure::Reconnect {
                    self.schedule_reconnect(session, generation);
                }
            }
            // It may have become ready after it was closed. Nobody else would close it now.
            Opened::Superseded => socket.close(),
        }
        opened
    }

    fn on_socket_event(&self, generation: u64, event: SocketEvent) {
        let (session, event) = {
            let st = self.state.lock().unwrap();
            if st.generation != generation {
                return;
            }
            // Here, because later the next engine may be there.
            let event = match event {
                SocketEvent::Transcript(e) => SocketEvent::Transcript(st.on_the_clock(e)),
                SocketEvent::Voice(voice) => SocketEvent::Voice(Voice { from: st.place(voice.from), to: st.place(voice.to), ..voice }),
                other => other,
            };
            (st.session, event)
        };
        match event {
            SocketEvent::Transcript(e) => self.on_transcript(session, e),
            SocketEvent::Voice(voice) => self.recognise(session, voice),
            SocketEvent::Error(e) => crate::warn!("asr", "{e}"),
            SocketEvent::Progress(p) => {
                self.state.lock().unwrap().notice = Some(tv("Downloading the speech model, {percent}%. This happens once.", &[("percent", p.to_string())]));
                self.emit_state();
            }
            SocketEvent::Late(late) => {
                self.state.lock().unwrap().late = late.then_some(generation);
                self.emit_state();
            }
            SocketEvent::Close { by_us, .. } => {
                if by_us || self.status() == "idle" {
                    return;
                }
                self.emit_state();
                self.schedule_reconnect(session, generation);
            }
        }
    }

    /// `generation` is the engine that was lost. Once there is another one, there is nothing to reconnect.
    fn schedule_reconnect(&self, session: u64, generation: u64) {
        let (_, local, _) = self.engine_choice();
        let delay = {
            let mut st = self.state.lock().unwrap();
            if st.reconnect_pending || st.generation != generation || !st.runs(session) {
                return;
            }
            if st.reconnects >= MAX_RECONNECTS {
                st.status = "paused".into();
                st.notice = Some(if local { t("Speech recognition stopped. Press resume to start it again.") } else { t("Connection lost. Press resume to reconnect.") });
                drop(st);
                return self.emit_state();
            }
            st.reconnects += 1;
            st.reconnect_pending = true;
            let numbers = [("n", st.reconnects.to_string()), ("max", MAX_RECONNECTS.to_string())];
            st.notice = Some(if local { tv("Speech recognition stopped, restarting ({n}/{max})…", &numbers) } else { tv("Connection lost, reconnecting ({n}/{max})…", &numbers) });
            Duration::from_millis((1000u64 << (st.reconnects - 1)).min(30_000))
        };
        self.emit_state();
        let Some(me) = self.arc() else { return };
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if me.state.lock().unwrap().generation == generation {
                me.open_socket(session, OnFailure::Reconnect).await;
            }
        });
    }

    /// Looks for the name of whoever says this sentence. Nobody waits for it.
    fn recognise(&self, session: u64, voice: Voice) {
        let (Some(names), Some(me)) = (self.deps.names.clone(), self.arc()) else { return };
        tauri::async_runtime::spawn(async move {
            let from = voice.from;
            let goes_on = || {
                let st = me.state.lock().unwrap();
                st.runs(session) && !st.practice
            };
            let Some(saved) = names.who_is(session, voice, goes_on).await else { return };
            let named = {
                let mut st = me.state.lock().unwrap();
                if !st.runs(session) {
                    return;
                }
                // Whoever was forgotten a moment ago gets no name any more.
                let Some(name) = names.name_of(&saved) else { return };
                st.names.push(Named { from, saved, name });
                st.named(from)
            };
            if let Some(named) = named {
                me.events.emit("named", &named);
            }
        });
    }

    /// A saved person was forgotten or has another name. So have their sentences then, at once.
    fn names_changed(&self) {
        let Some(names) = &self.deps.names else { return };
        let mut told = vec![];
        {
            let mut st = self.state.lock().unwrap();
            for Named { from, saved, name: before } in std::mem::take(&mut st.names) {
                let name = names.name_of(&saved);
                if name.as_ref() != Some(&before) {
                    told.extend(st.place_of(from).map(|seg| json!({ "seg": seg, "from": from, "name": name.as_ref().map(|name| format!("{name}?")) })));
                }
                st.names.extend(name.map(|name| Named { from, saved, name }));
            }
        }
        told.iter().for_each(|named| self.events.emit("named", named));
    }

    fn on_transcript(&self, session: u64, event: TranscriptEvent) {
        self.events.emit("transcript", &serde_json::to_value(&event).unwrap_or_default());
        let key = event.channel.clone().unwrap_or_else(|| "all".into());
        let (close, first_words, named) = {
            let mut st = self.state.lock().unwrap();
            // The listeners took so long that the next session has begun.
            if st.session != session {
                return;
            }
            st.last_words_at = Some(Instant::now());
            let words = !event.text.trim().is_empty();
            let first_words = words && !st.heard;
            st.heard |= words;
            if event.is_final || !words {
                st.open_sentences.remove(&key);
            } else {
                st.open_sentences.insert(key.clone());
            }
            let of_them = event.from.filter(|_| event.channel.as_deref() == Some("them"));
            let close = event.is_final && {
                let segment = Segment { text: event.text, timestamp: now_ms(), confidence: event.confidence, speaker: event.speaker, channel: event.channel, from: event.from, to: event.to, one_voice: false };
                st.segments.push(segment.clone());
                let pending = st.pending.entry(key.clone()).or_default();
                pending.push(segment);
                event.speech_final || now_ms() - pending[0].timestamp > UTTERANCE_MAX_MS
            };
            (close, first_words, of_them.and_then(|from| st.named(from)))
        };
        if first_words {
            self.emit_state();
        }
        if let Some(named) = named {
            self.events.emit("named", &named);
        }
        if close {
            self.close_utterance(&key);
        }
    }

    fn close_utterance(&self, key: &str) {
        let utterance = {
            let mut st = self.state.lock().unwrap();
            let Some(pending) = st.pending.remove(key).filter(|p| !p.is_empty()) else { return };
            let last = pending.last().unwrap();
            let u = Utterance { text: pending.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" "), speaker: last.speaker, channel: last.channel.clone(), timestamp: now_ms() };
            st.last_utterance = Some(u.clone());
            if u.channel.as_deref() != Some("you") {
                st.last_other = Some(u.clone());
            }
            u
        };
        self.events.emit("utterance", &serde_json::to_value(&utterance).unwrap_or_default());
    }

    fn emit_state(&self) {
        self.events.emit("state", &self.state());
    }
}

impl SessionView for RecordingSession {
    fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String {
        self.recent_for_requests(minutes, min_chars)
    }
    fn last_utterance(&self) -> Option<Utterance> {
        self.last_to_answer()
    }
    fn is_idle(&self) -> bool {
        self.state.lock().unwrap().over()
    }
}

impl TranscriptSource for RecordingSession {
    fn transcript_text(&self) -> String {
        self.transcript_for_requests()
    }
    fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String {
        self.recent_for_requests(minutes, min_chars)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::meeting_event::tests::{for_event, guest};
    use crate::chat::{Capture, ChatDeps, ChatService};
    use crate::llm::{Chat, Llm};
    use crate::refine_queue::{FinalText, RefineQueue};
    use crate::settings::{Meta, Origin};
    use crate::suggestions::SuggestionService;
    use crate::test_server::{Reply, TestServer};
    use crate::transcript_files::TranscriptAutosave;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    use tokio::sync::oneshot;

    pub(crate) struct FakeSocket {
        sink: SocketSink,
        pub(crate) voices: bool,
        open: AtomicBool,
        pub(crate) audio: Mutex<Vec<u8>>,
        /// False: an engine that takes both sides mixed into one stream.
        stereo: AtomicBool,
        /// The unfinished sentences as (side, words), in the order they began.
        live: Mutex<Vec<(String, String)>>,
        /// Runs when the session asks for the last words, and when it closes the engine.
        pub(crate) at_the_end: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        /// What `connect` waits for; without it the engine is ready at once.
        start: Mutex<Option<oneshot::Receiver<Result<(), String>>>>,
        /// What `finish_speech` waits for, besides its limit and the end of the engine; without it nothing is left.
        last_words: Mutex<Option<oneshot::Receiver<()>>>,
        /// Somebody speaks, and there are no words yet.
        pub(crate) speech: AtomicBool,
        /// The limit of each `finish_speech`.
        pub(crate) finished: Mutex<Vec<Duration>>,
    }

    /// The newest engine the session opened.
    pub(crate) type LastSocket = Arc<Mutex<Option<Arc<FakeSocket>>>>;

    pub(crate) fn fake_sockets(last: LastSocket) -> CreateSocket {
        Arc::new(move |_d, _l, sink, voices| {
            let s = Arc::new(FakeSocket { voices, ..FakeSocket::new(sink) });
            *last.lock().unwrap() = Some(s.clone());
            s as Arc<dyn TranscriptionSocket>
        })
    }

    impl FakeSocket {
        fn new(sink: SocketSink) -> FakeSocket {
            FakeSocket { sink, voices: false, open: AtomicBool::new(false), audio: Mutex::default(), stereo: AtomicBool::new(true), live: Mutex::default(), at_the_end: Mutex::new(None), start: Mutex::new(None), last_words: Mutex::new(None), speech: AtomicBool::new(false), finished: Mutex::default() }
        }

        /// The engine has something left to finish until the test says that it is done.
        pub(crate) fn has_last_words(&self) -> oneshot::Sender<()> {
            let (done, is_done) = oneshot::channel();
            *self.last_words.lock().unwrap() = Some(is_done);
            done
        }

        fn run_at_the_end(&self) {
            let f = self.at_the_end.lock().unwrap().clone();
            if let Some(f) = f {
                f();
            }
        }
    }

    #[async_trait::async_trait]
    impl TranscriptionSocket for FakeSocket {
        fn is_open(&self) -> bool {
            self.open.load(Ordering::SeqCst)
        }
        fn stereo(&self) -> bool {
            self.stereo.load(Ordering::SeqCst)
        }
        async fn connect(&self) -> Result<(), String> {
            let start = self.start.lock().unwrap().take();
            if let Some(start) = start {
                start.await.unwrap()?;
            }
            self.open.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn send_audio(&self, pcm16: &[u8]) {
            self.audio.lock().unwrap().extend_from_slice(pcm16);
        }
        fn hears_speech(&self) -> bool {
            self.speech.load(Ordering::SeqCst)
        }
        async fn finish_speech(&self, limit: Duration) {
            self.finished.lock().unwrap().push(limit);
            let Some(mut done) = self.last_words.lock().unwrap().take() else { return };
            let began = Instant::now();
            while self.is_open() && began.elapsed() < limit && done.try_recv() == Err(oneshot::error::TryRecvError::Empty) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        fn flush(&self) {
            self.run_at_the_end();
        }
        fn hand_on_live(&self) {
            let live = std::mem::take(&mut *self.live.lock().unwrap());
            for (side, words) in live {
                said(self, &words, &side, true);
            }
        }
        fn close(&self) {
            self.open.store(false, Ordering::SeqCst);
            self.run_at_the_end();
        }
    }

    fn setup() -> (Arc<RecordingSession>, LastSocket, Arc<MeetingStore>) {
        setup_with(None)
    }

    fn setup_with(on_started: Hook) -> (Arc<RecordingSession>, LastSocket, Arc<MeetingStore>) {
        setup_hooked(on_started, None)
    }

    type Hook = Option<Arc<dyn Fn() + Send + Sync>>;

    fn setup_hooked(on_started: Hook, on_discarded: Hook) -> (Arc<RecordingSession>, LastSocket, Arc<MeetingStore>) {
        let last = LastSocket::default();
        let (session, meetings) = setup_engines(on_started, on_discarded, None, fake_sockets(last.clone()));
        (session, last, meetings)
    }

    /// The engines in the order the session opened them. Each starts, or fails to, when the test says so. The last field
    /// is the sound that the session has handed on, with the meeting's id.
    #[derive(Clone, Default)]
    struct SlowEngines(Arc<Mutex<Vec<(Arc<FakeSocket>, Option<oneshot::Sender<Result<(), String>>>)>>>, Arc<Mutex<Weak<RecordingSession>>>, Arc<Mutex<Vec<(String, Vec<u8>)>>>);

    impl SlowEngines {
        fn setup() -> (Arc<RecordingSession>, SlowEngines, Arc<MeetingStore>) {
            SlowEngines::setup_ending(None)
        }
        fn setup_ending(on_sound_end: Option<OnSoundEnd>) -> (Arc<RecordingSession>, SlowEngines, Arc<MeetingStore>) {
            let engines = SlowEngines::default();
            let opened = engines.clone();
            let create: CreateSocket = Arc::new(move |_d, _l, sink, _voices| {
                let (start, started) = oneshot::channel();
                let s = Arc::new(FakeSocket { start: Mutex::new(Some(started)), ..FakeSocket::new(sink) });
                opened.0.lock().unwrap().push((s.clone(), Some(start)));
                s
            });
            let kept = engines.2.clone();
            let on_sound: OnSound = Arc::new(move |id, pcm16| kept.lock().unwrap().push((id.into(), pcm16.to_vec())));
            let (session, meetings) = setup_sound(None, None, Some(on_sound), on_sound_end, create);
            *engines.1.lock().unwrap() = Arc::downgrade(&session);
            (session, engines, meetings)
        }
        fn count(&self) -> usize {
            self.0.lock().unwrap().len()
        }
        fn get(&self, n: usize) -> Arc<FakeSocket> {
            self.0.lock().unwrap()[n].0.clone()
        }
        /// Engines that nobody closed: a real one is a speech process that stays until the app quits.
        fn open(&self) -> usize {
            self.0.lock().unwrap().iter().filter(|(s, _)| s.is_open()).count()
        }
        /// The newest engine stops by itself.
        fn lose(&self) {
            let engine = self.get(self.count() - 1);
            engine.open.store(false, Ordering::SeqCst);
            (engine.sink)(SocketEvent::Close { code: 1006, reason: "gone".into(), by_us: false });
        }
        /// A meeting that records on a new engine.
        async fn recording(&self, session: &Arc<RecordingSession>) {
            let start = self.connecting(session, false).await;
            self.report(self.count() - 1, Ok(())).await;
            start.await.unwrap().unwrap();
            assert_eq!(session.status(), "recording");
        }
        /// Engine `n` reports. The session has dealt with it when this returns: whoever opened the engine has let go of it.
        async fn report(&self, n: usize, result: Result<(), String>) {
            let start = self.0.lock().unwrap()[n].1.take().unwrap();
            start.send(result).unwrap();
            let session = self.1.lock().unwrap().upgrade().unwrap();
            let let_go = || {
                let engine = self.get(n);
                // Counted while the session cannot change its engine.
                let st = session.state.lock().unwrap();
                let in_use = st.socket.as_ref().is_some_and(|s| std::ptr::addr_eq(Arc::as_ptr(s), Arc::as_ptr(&engine)));
                // This look, the list, and the session when it is its engine.
                Arc::strong_count(&engine) == 2 + usize::from(in_use)
            };
            until("the session to deal with it", let_go).await;
        }
        /// Starts a session, up to the moment where it waits for its engine.
        async fn connecting(&self, session: &Arc<RecordingSession>, practice: bool) -> tokio::task::JoinHandle<Result<(), String>> {
            let (s, before) = (session.clone(), self.count());
            let start = tokio::spawn(async move { if practice { s.start_practice().await } else { s.start().await.map(|_| ()) } });
            until("the engine", || self.count() > before).await;
            assert_eq!(session.status(), "connecting");
            start
        }
    }

    fn setup_engines(on_started: Hook, on_discarded: Hook, on_sound: Option<OnSound>, create_socket: CreateSocket) -> (Arc<RecordingSession>, Arc<MeetingStore>) {
        setup_sound(on_started, on_discarded, on_sound, None, create_socket)
    }

    fn setup_sound(on_started: Hook, on_discarded: Hook, on_sound: Option<OnSound>, on_sound_end: Option<OnSoundEnd>, create_socket: CreateSocket) -> (Arc<RecordingSession>, Arc<MeetingStore>) {
        let dir = crate::test_dir::test_dir("session");
        let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "1".into(), platform: "win32".into(), locale: "en".into() }));
        let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
        let session = RecordingSession::new(SessionDeps {
            settings,
            meetings: meetings.clone(),
            asr_model: None,
            refine: None,
            cloud_transcription: Arc::new(|| true),
            on_storing: None,
            on_finished: None,
            on_discarded: on_discarded.map(|f| Arc::new(move |_: &str| f()) as Arc<dyn Fn(&str) + Send + Sync>),
            on_started,
            on_sound,
            on_sound_end,
            names: None,
            create_socket: Some(create_socket),
        });
        (session, meetings)
    }

    /// The engine has finished a sentence. Its live words are gone with it; those of another sentence are not.
    /// A finished sentence with its place in the sound, in ms.
    pub(crate) fn said_between(engine: &FakeSocket, text: &str, channel: &str, from: f64, to: f64) {
        (engine.sink)(SocketEvent::Transcript(TranscriptEvent { text: text.into(), is_final: true, speech_final: true, channel: Some(channel.into()), from: Some(from), to: Some(to), ..Default::default() }));
    }

    /// What a sentence of the other side sounds like. The words come by themselves.
    pub(crate) fn sounded_between(engine: &FakeSocket, from: f64, to: f64) {
        (engine.sink)(SocketEvent::Voice(Voice { from, to, sound: vec![0.1; ((to - from) * 16.0) as usize] }));
    }

    pub(crate) fn said(socket: &FakeSocket, text: &str, channel: &str, speech_final: bool) {
        socket.live.lock().unwrap().retain(|(side, words)| side != channel || !text.starts_with(words.as_str()));
        (socket.sink)(SocketEvent::Transcript(TranscriptEvent { text: text.into(), is_final: true, speech_final, confidence: 1.0, channel: Some(channel.into()), ..Default::default() }));
    }

    #[tokio::test]
    async fn utterances_close_per_channel_and_finish_saves_the_meeting() {
        let (session, socket, meetings) = setup();
        let heard = Arc::new(Mutex::new(vec![]));
        let h = heard.clone();
        session.events.on("utterance", move |u| h.lock().unwrap().push(u["text"].as_str().unwrap().to_string()));
        session.start().await.unwrap();
        assert_eq!(session.status(), "recording");
        let s = socket.lock().unwrap().clone().unwrap();
        said(&s, "So how would you design", "them", false);
        said(&s, "Hm", "you", true);
        said(&s, "a rate limiter?", "them", true);
        assert_eq!(*heard.lock().unwrap(), vec!["Hm".to_string(), "So how would you design a rate limiter?".to_string()]);
        assert_eq!(session.last_to_answer().unwrap().channel.as_deref(), Some("them"));
        assert_eq!(session.transcript(), "Them: So how would you design\nYou: Hm\nThem: a rate limiter?");
        session.send_audio(&[0u8; 8]);
        assert_eq!(s.audio.lock().unwrap().len(), 8);
        let m = session.finish().await.unwrap();
        assert_eq!(m.title, "So how would you design Hm a rate limiter");
        assert_eq!(meetings.list().len(), 1);
        assert_eq!(session.status(), "idle");
        assert!(!s.is_open());
    }

    #[tokio::test]
    async fn until_the_archive_has_the_meeting_there_is_a_draft_of_it() {
        // A copy on the disk is made from the draft, and goes when there is none (unfinished.rs).
        let (session, socket, meetings) = setup();
        let ids = Arc::new(Mutex::new(vec![]));
        let (log, s) = (ids.clone(), Arc::downgrade(&session));
        let look = move || log.lock().unwrap().push(s.upgrade().unwrap().draft().map(|m| (m.id, m.full_transcript_text)));
        let at_change = look.clone();
        meetings.on_changed(move |_| at_change());
        let s = Arc::downgrade(&session);
        session.events.on("state", move |_| {
            if s.upgrade().unwrap().status() == "idle" {
                look();
            }
        });
        let s = Arc::downgrade(&session);
        let gone = Arc::new(AtomicBool::new(false));
        let told = gone.clone();
        session.events.on("stored", move |_| told.store(s.upgrade().unwrap().draft().is_none(), Ordering::SeqCst));
        session.start().await.unwrap();
        assert!(session.draft().is_none(), "nothing was said");
        said(&socket.lock().unwrap().clone().unwrap(), "The launch is in May", "them", true);
        let draft = session.draft().unwrap();
        let saved = session.finish().await.unwrap();
        assert_eq!((saved.id.as_str(), saved.start_time), (draft.id.as_str(), draft.start_time));
        let there = Some((saved.id.clone(), saved.full_transcript_text.clone()));
        assert_eq!(*ids.lock().unwrap(), [there.clone(), there], "when the session is over, and when the archive has it");
        assert!(gone.load(Ordering::SeqCst), "and then somebody is told that the copy can go");

        // The next meeting is another one. Discarded, nothing of it is left at once.
        session.start().await.unwrap();
        said(&socket.lock().unwrap().clone().unwrap(), "Hello", "them", true);
        assert_ne!(session.draft().unwrap().id, saved.id);
        ids.lock().unwrap().clear();
        session.cancel();
        assert_eq!((ids.lock().unwrap().as_slice(), session.draft()), (&[None][..], None));
    }

    #[tokio::test]
    async fn the_event_is_the_meetings_from_the_moment_it_is_there() {
        let (session, socket, meetings) = setup();
        let weekly = || for_event("Haftalık görüşme", vec![guest("Ayşe", "ayse@example.com")]);
        assert!(!session.set_event(0, weekly()), "nothing goes on");
        session.start().await.unwrap();
        let first = session.going_on().unwrap().number;
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        assert_eq!(session.draft().map(|m| (m.title, m.event)), Some(("The launch is in May".into(), None)));
        assert!(session.set_event(first, weekly()));
        assert_eq!(session.draft().map(|m| (m.title, m.event)), Some(("Haftalık görüşme".into(), Some(weekly()))));
        // Nothing of it goes along with a question or a suggestion.
        assert!(!session.transcript_text().contains("Haftalık") && !TranscriptSource::recent_transcript(&*session, 60, 0).contains("Ayşe"));
        let stored = session.finish().await.unwrap();
        assert_eq!((stored.title.as_str(), &stored.event, meetings.get(&stored.id).unwrap().event), ("Haftalık görüşme", &Some(weekly()), Some(weekly())));
        assert!(!session.set_event(first, weekly()), "it is over");

        // The next meeting has nothing of it, also when the answer for the first one comes only now.
        session.start().await.unwrap();
        assert!(!session.set_event(first, weekly()));
        said(&socket.lock().unwrap().clone().unwrap(), "The price is forty.", "them", true);
        assert_eq!(session.finish().await.map(|m| (m.title, m.event)), Some(("The price is forty".into(), None)));
        session.start_practice().await.unwrap();
        assert!(!session.set_event(session.going_on().unwrap().number, weekly()));
        session.end_practice();
    }

    #[tokio::test]
    async fn an_event_that_comes_while_finish_waits_still_counts() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        let number = session.going_on().unwrap().number;
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        let done = engine.has_last_words();
        let finish = finish_waits(&session).await;
        assert!(session.set_event(number, for_event("Haftalık görüşme", vec![])));
        done.send(()).unwrap();
        assert_eq!(finish.await.unwrap().unwrap().title, "Haftalık görüşme");
    }

    #[tokio::test]
    async fn the_answer_button_takes_the_other_side() {
        let (session, socket, _m) = setup();
        let current = || socket.lock().unwrap().clone().unwrap();
        let answered = || session.last_to_answer().map(|u| u.text);

        session.start().await.unwrap();
        said(&current(), "What is your price?", "them", true);
        said(&current(), "Yes, of course", "you", true);
        assert_eq!(answered().as_deref(), Some("What is your price?"));
        assert_eq!(SessionView::last_utterance(session.as_ref()).map(|u| u.text).as_deref(), Some("What is your price?"));

        // A new session where only the user spoke: nothing to answer while the other side is captured.
        session.cancel();
        session.start().await.unwrap();
        said(&current(), "Yes, of course", "you", true);
        assert_eq!(answered(), None);
        session.set_hears_other_side(false); // Linux, old macOS, microphone only
        assert_eq!(answered().as_deref(), Some("Yes, of course"));

        // The next session starts out expecting the other side again.
        session.cancel();
        session.start().await.unwrap();
        said(&current(), "Let me think", "you", true);
        assert_eq!(answered(), None);

        // An engine that mixes both sides gives no channel.
        (current().sink)(SocketEvent::Transcript(TranscriptEvent { text: "And the deadline?".into(), is_final: true, speech_final: true, confidence: 1.0, ..Default::default() }));
        assert_eq!(answered().as_deref(), Some("And the deadline?"));
    }

    #[tokio::test]
    async fn the_page_is_told_once_that_something_was_heard() {
        for practice in [false, true] {
            let (session, socket, _m) = setup();
            let told = Arc::new(Mutex::new(vec![]));
            let log = told.clone();
            session.events.on("state", move |s| log.lock().unwrap().push(s["heard"].clone()));
            for _ in 0..2 {
                if practice { session.start_practice().await.unwrap() } else { drop(session.start().await.unwrap()) }
                let engine = socket.lock().unwrap().clone().unwrap();
                live_from(&engine, "", "them"); // words that the engine took back before they were shown
                assert_eq!(session.state()["heard"], false);
                told.lock().unwrap().clear();
                // Live words count: they are in the meeting when it is finished now.
                live_from(&engine, "The launch", "you");
                live_from(&engine, "The launch is", "you");
                said(&engine, "The launch is in May.", "you", true);
                assert_eq!((session.state()["heard"].clone(), told.lock().unwrap().clone()), (json!(true), vec![json!(true)]));
                session.cancel();
            }
        }
    }

    /// The engine is gone, and no reconnect has worked.
    pub(crate) fn lose_for_good(session: &RecordingSession, engine: &FakeSocket) {
        session.state.lock().unwrap().reconnects = MAX_RECONNECTS;
        engine.open.store(false, Ordering::SeqCst);
        (engine.sink)(SocketEvent::Close { code: 1006, reason: "gone".into(), by_us: false });
    }

    pub(crate) fn keep_local(session: &RecordingSession, on: bool) {
        session.deps.settings.update(&json!({ "keepMeetingsLocal": on }), Origin::Local);
        session.sync_privacy(); // what the settings listener in App::start does
    }

    #[tokio::test]
    async fn the_text_is_late_until_that_engine_has_caught_up_or_is_gone() {
        let (session, socket, _m) = setup();
        let current = || socket.lock().unwrap().clone().unwrap();
        let read = Arc::new(Mutex::new(false)); // what the page was told last
        let (told, s) = (read.clone(), Arc::downgrade(&session));
        session.events.on("state", move |_| *told.lock().unwrap() = s.upgrade().unwrap().is_late());
        session.start().await.unwrap();
        let first = current();
        (first.sink)(SocketEvent::Late(true));
        assert!(*read.lock().unwrap());
        session.pause();
        assert!(*read.lock().unwrap(), "also in a pause, because Finish would lose the same words");
        session.resume();
        (first.sink)(SocketEvent::Late(false));
        assert!(!*read.lock().unwrap());

        // It is ended because it is too slow, and what the user reads then is that the next one begins.
        (first.sink)(SocketEvent::Late(true));
        first.open.store(false, Ordering::SeqCst);
        (first.sink)(SocketEvent::Close { code: 9, reason: "gone".into(), by_us: false });
        assert!(!*read.lock().unwrap());
        until("the next engine", || !Arc::ptr_eq(&current(), &first) && session.status() == "recording").await;
        (first.sink)(SocketEvent::Late(true));
        assert!(!*read.lock().unwrap(), "the one before says nothing about the next");
        (current().sink)(SocketEvent::Late(true));
        assert!(*read.lock().unwrap());
        said(&current(), "The launch is in May.", "them", true);
        session.finish().await.unwrap();
        assert!(!*read.lock().unwrap());
    }

    #[tokio::test]
    async fn a_meeting_that_was_private_at_any_moment_stays_private() {
        let (session, socket, meetings) = setup();
        let current = || socket.lock().unwrap().clone().unwrap();
        session.start().await.unwrap();
        said(&current(), "The salary is confidential", "them", true);
        assert!(!session.is_private());
        assert_eq!(session.draft().unwrap().local_only, None);

        keep_local(&session, true);
        assert_eq!(session.draft().unwrap().local_only, Some(true)); // the minute-by-minute file must know too
        keep_local(&session, false);
        assert!(session.is_private());

        let meeting = session.finish().await.unwrap();
        assert_eq!((meeting.local_only, meeting.status.as_str()), (Some(true), "completed"));
        assert_eq!(meetings.list()[0].local_only, Some(true));
        assert!(session.is_private(), "a finished private meeting stays private until the next one");

        session.start().await.unwrap();
        assert!(!session.is_private());
        said(&current(), "Nothing secret", "them", true);
        assert_eq!(session.finish().await.unwrap().local_only, None);
    }

    #[tokio::test]
    async fn the_switch_counts_at_start_and_at_finish_and_outlives_a_discard() {
        let (session, socket, _m) = setup();
        let current = || socket.lock().unwrap().clone().unwrap();
        keep_local(&session, true); // no session: nothing to mark
        assert!(!session.is_private());

        session.start().await.unwrap(); // on from the first moment, off before a word is said
        keep_local(&session, false);
        said(&current(), "Hello", "them", true);
        assert!(session.is_private());
        session.cancel();
        keep_local(&session, false);
        assert!(session.is_private(), "a discarded private meeting stays private until the next one");

        session.start().await.unwrap();
        assert!(!session.is_private());
        said(&current(), "Hello", "them", true);
        // The listener has not run yet when Finish is pressed.
        session.deps.settings.update(&json!({ "keepMeetingsLocal": true }), Origin::Local);
        assert_eq!(session.finish().await.unwrap().local_only, Some(true));
        assert!(session.is_private());
    }

    #[tokio::test]
    async fn a_finished_private_meeting_is_not_attached_to_new_questions() {
        for private in [true, false] {
            let (session, socket, _m) = setup();
            let texts = |s: &RecordingSession| (SessionView::recent_transcript(s, 15, 4000), TranscriptSource::transcript_text(s), TranscriptSource::recent_transcript(s, 15, 3000));
            keep_local(&session, private);
            session.start().await.unwrap();
            said(&socket.lock().unwrap().clone().unwrap(), "The salary is confidential", "them", true);
            let live = "Them: The salary is confidential".to_string();
            assert_eq!(texts(&session), (live.clone(), live.clone(), live.clone()), "live answers use the transcript either way");
            assert!(session.last_to_answer().is_some());

            session.finish().await;
            assert_eq!(session.transcript(), live, "the app's own window still shows it");
            if private {
                assert_eq!(texts(&session), (String::new(), String::new(), String::new()));
                assert_eq!(session.last_to_answer(), None);
            } else {
                assert_eq!(texts(&session), (live.clone(), live.clone(), live));
                assert!(session.last_to_answer().is_some());
            }
        }
    }

    #[tokio::test]
    async fn finish_takes_the_sentence_another_thread_is_handing_on() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        let current = socket.lock().unwrap().clone().unwrap();
        // The second pass as in LocalAsrSocket: its lines go through the session's listeners, and Finish flushes it.
        let s = current.clone();
        let queue = RefineQueue::new(Arc::new(move |f: FinalText, _| said(&s, &f.text, "them", f.speech_final)));
        let q = queue.clone();
        *current.at_the_end.lock().unwrap() = Some(Arc::new(move || q.flush()));
        let (started, has_started) = std::sync::mpsc::channel();
        session.events.on("transcript", move |_| {
            let _ = started.send(());
            std::thread::sleep(Duration::from_millis(100));
        });

        let id = queue.hold(FinalText { channel: 1, text: "live words".into(), speech_final: true, ..Default::default() });
        let handing_on = std::thread::spawn(move || queue.resolve(id, "The last words"));
        has_started.recv().unwrap();
        let meeting = session.finish().await.expect("a meeting with that sentence");
        assert_eq!(meeting.full_transcript_text, "Them: The last words");
        handing_on.join().unwrap();
    }

    /// A meeting in which both sides are in the middle of a sentence. One of "them" waits for its second pass, too.
    async fn interrupted(waiting: bool) -> (Arc<RecordingSession>, Arc<MeetingStore>) {
        let (session, socket, meetings) = setup();
        session.start().await.unwrap();
        let current = socket.lock().unwrap().clone().unwrap();
        said(&current, "The launch is in May.", "them", true);
        said(&current, "We need a price.", "you", true);
        live_from(&current, "And who", "them");
        live_from(&current, "Can you send", "you");
        live_from(&current, "And who owns", "them");
        if waiting {
            let (s, asked) = (Arc::downgrade(&current), AtomicBool::new(false));
            *current.at_the_end.lock().unwrap() = Some(Arc::new(move || {
                if !asked.swap(true, Ordering::SeqCst) {
                    said(&s.upgrade().unwrap(), "It is forty.", "them", true);
                }
            }));
        }
        (session, meetings)
    }

    #[tokio::test]
    async fn finish_keeps_the_sentences_that_both_sides_are_in_the_middle_of() {
        for (waiting, end) in [(false, "Them: And who owns\nYou: Can you send"), (true, "Them: It is forty. And who owns\nYou: Can you send")] {
            let (session, meetings) = interrupted(waiting).await;
            let meeting = session.finish().await.unwrap();
            assert_eq!(meeting.full_transcript_text, format!("Them: The launch is in May.\nYou: We need a price.\n{end}"));
            assert_eq!(meetings.list()[0].transcript.len(), if waiting { 5 } else { 4 }, "each of them once");
            assert!(crate::transcript_files::transcript_text(&meeting).contains("Them: And who owns") || waiting);
        }

        // They are all that was said.
        let (session, socket, meetings) = setup();
        session.start().await.unwrap();
        live_from(&socket.lock().unwrap().clone().unwrap(), "Can you hear", "them");
        // On a break the engine hears nothing more, so the sentence never ends by itself.
        session.pause();
        assert_eq!(session.finish().await.expect("a meeting").full_transcript_text, "Them: Can you hear");
        assert_eq!(meetings.list().len(), 1);
    }

    #[tokio::test]
    async fn a_discarded_meeting_keeps_no_live_words_either() {
        let (session, meetings) = interrupted(true).await;
        session.cancel();
        assert_eq!((session.segment_count(), session.transcript().as_str(), meetings.list().len()), (0, "", 0));
    }

    /// Finish has been pressed, and the engine still works on the last words.
    async fn finish_waits(session: &Arc<RecordingSession>) -> tokio::task::JoinHandle<Option<Meeting>> {
        let s = session.clone();
        let finish = tokio::spawn(async move { s.finish().await });
        until("the wait", || session.state()["finishing"] == true).await;
        finish
    }

    #[tokio::test]
    async fn finish_completes_the_last_sentence_and_hears_nothing_after_it() {
        for paused in [false, true] {
            let (session, socket, meetings) = setup();
            session.start().await.unwrap();
            assert_eq!(session.state()["finishing"], false);
            let engine = socket.lock().unwrap().clone().unwrap();
            said(&engine, "The launch is in May.", "them", true);
            live_from(&engine, "And who", "them");
            if paused {
                session.pause();
            }
            let status = session.status();
            let done = engine.has_last_words();
            let finish = finish_waits(&session).await;
            assert_eq!(session.status(), status, "the page still shows the session");
            assert!(SessionView::is_idle(&*session), "for chat and suggestions it is over");
            session.send_audio(&[1; 8]);
            assert!(engine.audio.lock().unwrap().is_empty(), "what is said after the press is not recorded");
            live_from(&engine, "And who owns", "them");
            said(&engine, "And who owns it?", "them", true);
            assert!(meetings.list().is_empty());
            done.send(()).unwrap();
            assert_eq!(finish.await.unwrap().unwrap().full_transcript_text, "Them: The launch is in May. And who owns it?");
            assert_eq!((meetings.list().len(), session.state()["finishing"].clone(), engine.is_open()), (1, json!(false), false));
        }
    }

    #[tokio::test]
    async fn finish_waits_three_seconds_at_most_and_loses_nothing() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();
        live_from(&engine, "And who owns", "them");
        let _never = engine.has_last_words();
        let began = Instant::now();
        assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: And who owns");
        assert!((2900..4500).contains(&began.elapsed().as_millis()), "{:?}", began.elapsed());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn several_finishes_at_one_moment_store_the_meeting_once() {
        for _ in 0..20 {
            let (session, socket, meetings) = setup();
            session.start().await.unwrap();
            let engine = socket.lock().unwrap().clone().unwrap();
            said(&engine, "The launch is in May.", "them", true);
            let done = engine.has_last_words();
            // The button, Quit and once more Quit.
            let together = Arc::new(tokio::sync::Barrier::new(3));
            let finishes: Vec<_> = (0..3)
                .map(|_| {
                    let (session, meetings, together) = (session.clone(), meetings.clone(), together.clone());
                    tokio::spawn(async move {
                        together.wait().await;
                        let meeting = session.finish().await;
                        // Quit ends the app after this.
                        (meeting.is_some(), meetings.list().len())
                    })
                })
                .collect();
            tokio::time::sleep(Duration::from_millis(20)).await;
            done.send(()).unwrap();
            let mut results = vec![];
            for f in finishes {
                results.push(f.await.unwrap());
            }
            results.sort();
            assert_eq!(results, [(false, 1), (false, 1), (true, 1)]);
        }
    }

    #[tokio::test]
    async fn two_finishes_that_are_both_under_way_store_the_meeting_once() {
        use futures_util::FutureExt;
        let (session, socket, meetings) = setup();
        session.start().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        let done = engine.has_last_words();
        let (mut button, mut quit) = (Box::pin(session.finish()), Box::pin(session.finish()));
        // Both have seen that the session runs, and none has stored anything.
        assert!((&mut button).now_or_never().is_none() && (&mut quit).now_or_never().is_none());
        assert!(meetings.list().is_empty());
        done.send(()).unwrap();
        // The second is asked first, so it would be the one to store when nothing held it back.
        let (second, first) = tokio::join!(quit, button);
        assert_eq!((first.is_some(), second.is_some(), meetings.list().len()), (true, false, 1));
    }

    #[tokio::test]
    async fn a_second_finish_leaves_the_next_session_alone() {
        let (session, socket, meetings) = setup();
        session.start().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        let done = engine.has_last_words();
        let (first, second) = (finish_waits(&session).await, tokio::spawn({ let s = session.clone(); async move { s.finish().await } }));
        tokio::time::sleep(Duration::from_millis(50)).await;
        // The next meeting begins in the very moment in which this one is over.
        let (s, begun) = (Arc::downgrade(&session), AtomicBool::new(false));
        session.events.on("state", move |state| {
            if state["status"] == "idle" && !begun.swap(true, Ordering::SeqCst) {
                futures_util::future::FutureExt::now_or_never(s.upgrade().unwrap().start());
            }
        });
        done.send(()).unwrap();
        assert!(first.await.unwrap().is_some() && second.await.unwrap().is_none());
        assert_eq!((session.status().as_str(), meetings.list().len()), ("recording", 1));
        said(&socket.lock().unwrap().clone().unwrap(), "Next one.", "them", true);
        assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: Next one.");
    }

    #[tokio::test]
    async fn the_x_while_finish_waits_discards_the_meeting_at_once() {
        for next in [false, true] {
            let discarded = Arc::new(Mutex::new(0));
            let d = discarded.clone();
            let (session, socket, meetings) = setup_hooked(None, Some(Arc::new(move || *d.lock().unwrap() += 1)));
            session.start().await.unwrap();
            let engine = socket.lock().unwrap().clone().unwrap();
            said(&engine, "The launch is in May.", "them", true);
            let _never = engine.has_last_words();
            let finish = finish_waits(&session).await;
            let began = Instant::now();
            session.cancel();
            assert_eq!((session.status().as_str(), session.segment_count(), engine.is_open()), ("idle", 0, false));
            if next {
                session.start().await.unwrap(); // before the first Finish has noticed
                live_from(&socket.lock().unwrap().clone().unwrap(), "Next", "them");
            }
            assert!(finish.await.unwrap().is_none());
            assert_eq!(session.segment_count(), 0, "the next meeting is in the middle of that sentence");
            assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
            assert_eq!((meetings.list().len(), *discarded.lock().unwrap()), (0, 1));
            if next {
                said(&socket.lock().unwrap().clone().unwrap(), "Next one.", "them", true);
                assert_eq!((session.status().as_str(), session.state()["finishing"].clone()), ("recording", json!(false)));
                assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: Next one.");
            }
        }
    }

    #[tokio::test]
    async fn the_x_while_the_last_words_come_in_leaves_the_next_session_alone() {
        let (session, socket, meetings) = setup();
        session.start().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        let (s, pressed) = (Arc::downgrade(&session), AtomicBool::new(false));
        *engine.at_the_end.lock().unwrap() = Some(Arc::new(move || {
            if !pressed.swap(true, Ordering::SeqCst) {
                let session = s.upgrade().unwrap();
                session.cancel();
                futures_util::future::FutureExt::now_or_never(session.start());
            }
        }));
        assert!(session.finish().await.is_none());
        assert_eq!((session.status().as_str(), meetings.list().len()), ("recording", 0));
        assert!(socket.lock().unwrap().clone().unwrap().is_open());
    }

    /// An end of the session on a thread of its own that has stopped inside the engine, until `go_on`.
    struct Held {
        go: std::sync::mpsc::Sender<()>,
        thread: std::thread::JoinHandle<bool>,
    }

    impl Held {
        /// `end` stops at its call number `call` to the engine.
        fn at(engine: &FakeSocket, call: usize, end: impl FnOnce() -> bool + Send + 'static) -> Held {
            let (stopped, has_stopped) = std::sync::mpsc::channel();
            let (go, may_go) = std::sync::mpsc::channel();
            let steps = Mutex::new((0, Some((stopped, may_go))));
            *engine.at_the_end.lock().unwrap() = Some(Arc::new(move || {
                let hold = {
                    let mut steps = steps.lock().unwrap();
                    steps.0 += 1;
                    if steps.0 == call + 1 { steps.1.take() } else { None }
                };
                if let Some((stopped, may_go)) = hold {
                    stopped.send(()).unwrap();
                    let _: Result<(), _> = may_go.recv_timeout(Duration::from_secs(20));
                }
            }));
            let thread = std::thread::spawn(end);
            has_stopped.recv().unwrap();
            Held { go, thread }
        }
        /// Whether that end stored a meeting.
        fn go_on(self) -> bool {
            self.go.send(()).unwrap();
            self.thread.join().unwrap()
        }
    }

    /// Ends the session in this way. True when that stored a meeting.
    fn end_by(session: &RecordingSession, way: &str) -> bool {
        match way {
            "the X" => drop(session.cancel()),
            "the end of the practice" => session.end_practice(),
            _ => return tauri::async_runtime::block_on(session.finish()).is_some(),
        }
        false
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_end_that_comes_late_leaves_the_next_session_alone() {
        // Two ends of one session meet. The first has got as far as asking the engine for its last words, or as closing
        // it, when the other runs through and a meeting begins. Then the first goes on.
        let (x, finish, over) = ("the X", "Finish", "the end of the practice");
        let mut cases = vec![(false, x, "close", finish), (false, x, "close", x), (false, finish, "last words", x), (false, finish, "close", x)];
        for late in [x, finish, over] {
            // One Finish waits for another.
            for other in [x, finish, over].into_iter().filter(|other| (late, *other) != (finish, finish)) {
                cases.extend(["last words", "close"].map(|at| (true, late, at, other)));
            }
        }
        for (practice, late, at, other) in cases {
            let what = format!("practice: {practice}, {late} held at \"{at}\", then {other}");
            let discarded = Arc::new(Mutex::new(0));
            let d = discarded.clone();
            let (session, socket, meetings) = setup_hooked(None, Some(Arc::new(move || *d.lock().unwrap() += 1)));
            if practice { session.start_practice().await.unwrap() } else { drop(session.start().await.unwrap()) }
            let engine = socket.lock().unwrap().clone().unwrap();
            said(&engine, "The launch is in May.", "you", true);
            // Discard does not ask a meeting's engine for words.
            let call = usize::from(at == "close" && (practice || late == finish));
            let s = session.clone();
            let held = Held::at(&engine, call, move || end_by(&s, late));
            let s = session.clone();
            let other_stored = std::thread::spawn(move || end_by(&s, other)).join().unwrap();
            assert_eq!(session.status(), "idle", "{what}");

            session.start().await.unwrap();
            let next = socket.lock().unwrap().clone().unwrap();
            said(&next, "The next meeting.", "them", true);
            live_from(&next, "And who", "them");
            let told = Arc::new(Mutex::new(vec![]));
            let log = told.clone();
            session.events.on("state", move |s| log.lock().unwrap().push(s["status"].clone()));
            let late_stored = held.go_on();

            // One of the two has ended the first session: the one that got to closing the engine before the other.
            let by = if at == "close" { late } else { other };
            assert_eq!((late_stored, other_stored), (!practice && by == finish && by == late, !practice && by == finish && by == other), "{what}");
            assert_eq!(*discarded.lock().unwrap(), usize::from(!practice && by == x), "{what}");
            assert_eq!(meetings.list().len(), usize::from(!practice && by == finish), "{what}");
            // Nothing has touched the meeting.
            assert_eq!((session.status().as_str(), session.state()["finishing"].clone(), next.is_open()), ("recording", json!(false), true), "{what}");
            assert_eq!((session.segment_count(), next.live.lock().unwrap().len()), (1, 1), "{what}");
            assert!(told.lock().unwrap().iter().all(|status| status == "recording"), "{what}: {told:?}");
            session.send_audio(&[1; 8]);
            assert_eq!(next.audio.lock().unwrap().len(), 8, "{what}");
            assert_eq!(session.finish().await.expect(&what).full_transcript_text, "Them: The next meeting. And who", "{what}");
        }
    }

    #[tokio::test]
    async fn no_single_step_of_an_end_reaches_the_next_session() {
        // Wherever a late end stands when the next session begins: before each of its steps.
        for practice in [false, true] {
            let (session, socket, _m) = setup();
            if practice { session.start_practice().await.unwrap() } else { drop(session.start().await.unwrap()) }
            let (ended, _) = session.newest();
            session.cancel();
            session.start().await.unwrap();
            let engine = socket.lock().unwrap().clone().unwrap();
            said(&engine, "The next meeting.", "them", true);
            live_from(&engine, "And who", "them");
            let asked = Arc::new(Mutex::new(0));
            let count = asked.clone();
            *engine.at_the_end.lock().unwrap() = Some(Arc::new(move || *count.lock().unwrap() += 1));

            assert!(!session.begin_ending(ended));
            assert_eq!(session.state()["finishing"], false, "a meeting that ends takes no sound any more");
            session.take_last_words(ended);
            session.take_last_words_of_practice();
            session.settle(Duration::ZERO, Duration::ZERO).await;
            session.settle_for_good(Duration::ZERO, Duration::ZERO).await;
            assert!(!session.end(ended, false, None));
            session.end_practice();
            assert_eq!((*asked.lock().unwrap(), engine.finished.lock().unwrap().len()), (0, 0));
            assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: The next meeting. And who");
        }
    }

    #[tokio::test]
    async fn the_x_after_the_end_leaves_what_was_said() {
        for practice in [true, false] {
            let (session, socket, _m) = setup();
            if practice { session.start_practice().await.unwrap() } else { drop(session.start().await.unwrap()) }
            said(&socket.lock().unwrap().clone().unwrap(), "I led the migration", "you", true);
            session.finish().await;
            // Pressed twice, or a moment after Finish: there is nothing left to discard.
            session.cancel();
            assert_eq!((session.status().as_str(), session.transcript().as_str()), ("idle", "You: I led the migration"));
        }
    }

    #[tokio::test]
    async fn a_session_goes_on_until_it_is_stored() {
        let (session, socket, _m) = setup();
        let is = |number, practice, ending| Some(GoingOn { number, practice, ending });
        assert_eq!(session.going_on(), None);
        session.start().await.unwrap();
        assert_eq!(session.going_on(), is(1, false, false));
        session.pause();
        assert_eq!(session.going_on(), is(1, false, false));
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        let done = engine.has_last_words();
        let finish = finish_waits(&session).await;
        assert_eq!(session.going_on(), is(1, false, true));
        done.send(()).unwrap();
        assert!(finish.await.unwrap().is_some());
        assert_eq!(session.going_on(), None);
        session.start_practice().await.unwrap();
        assert_eq!(session.going_on(), is(2, true, false));
    }

    #[tokio::test]
    async fn while_finish_waits_nothing_else_moves_the_session() {
        let (session, socket, meetings) = setup();
        session.start().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();
        said(&engine, "The launch is in May.", "them", true);
        let done = engine.has_last_words();
        let finish = finish_waits(&session).await;
        // The shortcut, a second Listen, a practice, and a new meeting language.
        session.pause();
        session.resume();
        session.start().await.unwrap();
        assert!(session.start_practice().await.is_err());
        session.deps.settings.update(&json!({ "audioLanguage": "tr" }), Origin::Local);
        session.sync_engine();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!((session.status().as_str(), session.segment_count(), engine.is_open()), ("recording", 1, true));
        // The engine is lost: nothing is reconnected any more.
        (engine.sink)(SocketEvent::Close { code: 1006, reason: "gone".into(), by_us: false });
        assert!(session.state()["notice"].is_null());
        done.send(()).unwrap();
        assert!(finish.await.unwrap().is_some());
        assert_eq!((meetings.list().len(), session.status().as_str()), (1, "idle"));
        assert!(Arc::ptr_eq(&engine, &socket.lock().unwrap().clone().unwrap()), "no other engine was opened");
    }

    #[tokio::test]
    async fn a_meeting_that_finish_still_waits_for_is_over_for_chat_and_suggestions() {
        for kind in ["private", "turns private", "normal"] {
            let w = wired_to(crate::app::utterance_heard);
            w.session.deps.settings.update(&json!({ "autoAnswer": "always", "suggestions": true }), Origin::Local);
            keep_local(&w.session, kind == "private");
            w.session.start().await.unwrap();
            w.hear("What salary did you offer?");
            until("the answer", || w.chat.history().len() == 2 && !w.chat.is_busy()).await;
            let engine = w.socket.lock().unwrap().clone().unwrap();
            let done = engine.has_last_words();
            let finish = finish_waits(&w.session).await;
            // Enough for an auto-answer and for a first suggestion while the meeting runs.
            w.hear("And what bonus did you promise to Ada for the whole of the next year, if she stays with us until then?");
            let nothing = |sent: &str| !sent.contains("salary") && !sent.contains("bonus");
            let mut typed = 0;
            if kind == "private" {
                let sent = w.ask("Write a mail").await;
                assert!(nothing(&sent) && !sent.contains("Noted"), "{sent}");
                assert!(!w.chat.clone().answer_last().await);
                typed += 1;
            }
            if kind == "turns private" {
                keep_local(&w.session, true);
            }
            done.send(()).unwrap();
            let meeting = finish.await.unwrap().unwrap();
            assert_eq!(meeting.is_local_only(), kind != "normal");
            assert!(meeting.full_transcript_text.contains("bonus"));
            // Suggestions wait two seconds for more words.
            tokio::time::sleep(Duration::from_millis(2300)).await;
            assert_eq!(w.server.requests().len(), 1 + typed, "{kind}: the answer from before, and what the user typed");
            assert_eq!(w.suggestions.state(), json!({ "topic": "", "items": [], "updating": false }));
            let sent = w.ask("Make it shorter").await;
            assert_eq!(nothing(&sent), kind != "normal", "{kind}: {sent}");
        }
    }

    struct Wired {
        session: Arc<RecordingSession>,
        socket: LastSocket,
        chat: Arc<ChatService>,
        suggestions: Arc<SuggestionService>,
        server: TestServer,
        /// While set, the state listener does not run: it is late and will read a newer status.
        late: Arc<AtomicBool>,
    }

    /// The checks run on the test's own thread, unlike app::utterance_heard: one starts only when the test waits.
    fn wired() -> Wired {
        wired_to(|u, _, chat, _| {
            if chat.hear(&serde_json::from_value(u.clone()).unwrap()) {
                tokio::spawn(chat.clone().drain());
            }
        })
    }

    /// Chat and suggestions connected to the session as in App::wire_events, with a real client and a local endpoint.
    fn wired_to(heard: impl Fn(&Value, &RecordingSession, &Arc<ChatService>, &Arc<SuggestionService>) + Send + Sync + 'static) -> Wired {
        wired_replying(vec![Reply::Text("**Noted.**")], heard)
    }

    fn wired_replying(replies: Vec<Reply>, heard: impl Fn(&Value, &RecordingSession, &Arc<ChatService>, &Arc<SuggestionService>) + Send + Sync + 'static) -> Wired {
        let (session, socket, _m) = setup();
        let server = TestServer::start(replies);
        let settings = session.deps.settings.clone();
        settings.update(&json!({ "ownKey": { "baseUrl": server.url, "model": "m", "key": "" }, "autoAnswer": "questions" }), Origin::Local);
        let llm: Arc<dyn Chat> = Arc::new(Llm::new(settings.clone()));
        let chat = ChatService::new(ChatDeps {
            settings: settings.clone(),
            llm: llm.clone(),
            session: session.clone(),
            capture: Arc::new(|| Box::pin(async { Ok(Capture { base64: String::new(), width: 0, height: 0 }) })),
            hide_for_capture: None,
            can_auto_answer: None,
            documents: None,
        });
        let suggestions = SuggestionService::new(settings, llm, session.clone(), chat.clone());
        let late = Arc::new(AtomicBool::new(false));
        connect(&session, &chat, &suggestions, late.clone(), heard);
        Wired { session, socket, chat, suggestions, server, late }
    }

    /// The listeners App::wire_events adds for chat and suggestions.
    pub(crate) fn connect(
        session: &Arc<RecordingSession>,
        chat: &Arc<ChatService>,
        suggestions: &Arc<SuggestionService>,
        late: Arc<AtomicBool>,
        heard: impl Fn(&Value, &RecordingSession, &Arc<ChatService>, &Arc<SuggestionService>) + Send + Sync + 'static,
    ) {
        let (s, c, g, was) = (Arc::downgrade(session), chat.clone(), suggestions.clone(), Mutex::new(Some(false)));
        session.events.on("state", move |_| {
            if late.load(Ordering::SeqCst) {
                return;
            }
            let mut was = was.lock().unwrap();
            let now = s.upgrade().unwrap().ended();
            crate::app::session_changed(*was, now, &c, &g);
            *was = now;
        });
        let (c, g) = (chat.clone(), suggestions.clone());
        session.events.on("started", move |_| crate::app::session_started(&c, &g));
        let (s, c, g) = (Arc::downgrade(session), chat.clone(), suggestions.clone());
        session.events.on("utterance", move |u| heard(u, &s.upgrade().unwrap(), &c, &g));
    }

    impl Wired {
        fn hear(&self, text: &str) {
            said(&self.socket.lock().unwrap().clone().unwrap(), text, "them", true);
        }
        /// Asks in chat and returns the request that went out for it.
        async fn ask(&self, text: &str) -> String {
            self.chat.clone().send(text.into(), None).await;
            self.server.requests().last().unwrap().clone()
        }
        fn number(&self) -> u64 {
            self.chat.history().last().unwrap().session
        }
    }

    #[tokio::test]
    async fn the_last_words_of_a_private_meeting_are_not_sent_after_it_ended() {
        let w = wired();
        keep_local(&w.session, true);
        w.session.start().await.unwrap();
        w.hear("What salary did you offer?");
        until("the answer", || w.chat.history().len() == 2).await;
        assert_eq!(w.server.requests().len(), 1, "during the meeting it is answered as usual");

        w.hear("And what bonus did you promise?");
        w.session.finish().await; // before the check of those words had a turn
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(w.server.requests().len(), 1);
    }

    #[tokio::test]
    async fn the_words_finish_brings_out_start_no_request_in_any_mode() {
        const RUNS: usize = 40;
        let mut sent = vec![];
        for mode in ["always", "questions"] {
            let mut meetings = vec![];
            for _ in 0..RUNS {
                let w = wired_to(crate::app::utterance_heard);
                w.session.deps.settings.update(&json!({ "autoAnswer": mode }), Origin::Local);
                keep_local(&w.session, true);
                w.session.start().await.unwrap();
                // A long meeting: putting it together takes a while, and a request could go out meanwhile.
                let line = Segment { text: "We talked about the plan for next year.".into(), confidence: 1.0, channel: Some("you".into()), ..Default::default() };
                w.session.state.lock().unwrap().segments = vec![line; 1200];
                let socket = w.socket.lock().unwrap().clone().unwrap();
                let s = Arc::downgrade(&socket);
                *socket.at_the_end.lock().unwrap() = Some(Arc::new(move || said(&s.upgrade().unwrap(), "What bonus did you promise?", "them", true)));
                live_from(&socket, "And when do you pay it", "them");
                let saved = w.session.finish().await.unwrap();
                assert!(saved.full_transcript_text.ends_with("Them: What bonus did you promise? And when do you pay it"), "the meeting keeps them");
                meetings.push(w);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            let requests: usize = meetings.iter().map(|w| w.server.requests().len()).sum();
            let shown: usize = meetings.iter().map(|w| w.chat.history().len()).sum();
            sent.push((mode, requests, shown));
        }
        assert_eq!(sent, [("always", 0, 0), ("questions", 0, 0)], "(mode, requests, messages) in {RUNS} meetings each");
    }

    #[tokio::test]
    async fn an_ending_session_counts_as_over_before_the_engine_hands_on_its_last_words() {
        for (private, discard) in [(true, false), (true, true), (false, false), (false, true)] {
            let (session, socket, meetings) = setup();
            keep_local(&session, private);
            session.start().await.unwrap();
            let current = socket.lock().unwrap().clone().unwrap();
            said(&current, "The salary is confidential", "them", true);
            assert!(!SessionView::is_idle(&*session));

            // What chat and suggestions would get while the session ends: at the flush, and when the engine closes.
            let seen = Arc::new(Mutex::new(vec![]));
            let (s, c, log) = (Arc::downgrade(&session), Arc::downgrade(&current), seen.clone());
            *current.at_the_end.lock().unwrap() = Some(Arc::new(move || {
                let s = s.upgrade().unwrap();
                said(&c.upgrade().unwrap(), "One last thing", "them", true);
                let nothing = SessionView::recent_transcript(&*s, 15, 4000).is_empty()
                    && TranscriptSource::transcript_text(&*s).is_empty()
                    && TranscriptSource::recent_transcript(&*s, 15, 3000).is_empty()
                    && s.last_to_answer().is_none();
                log.lock().unwrap().push((SessionView::is_idle(&*s), nothing));
            }));
            if discard {
                session.cancel();
                assert_eq!(*seen.lock().unwrap(), [(true, private)]);
                assert!(meetings.list().is_empty());
            } else {
                session.finish().await;
                assert_eq!(*seen.lock().unwrap(), [(true, private), (true, private)]);
                assert_eq!(meetings.list()[0].full_transcript_text, "Them: The salary is confidential One last thing");
            }

            session.start().await.unwrap();
            assert!(!SessionView::is_idle(&*session), "the next session listens again");
            said(&socket.lock().unwrap().clone().unwrap(), "Nothing secret", "them", true);
            assert_eq!(SessionView::recent_transcript(&*session, 15, 4000), "Them: Nothing secret");
        }
    }

    #[tokio::test]
    async fn words_from_the_speech_thread_are_checked_and_read_for_suggestions() {
        let w = wired();
        w.session.deps.settings.update(&json!({ "suggestions": true }), Origin::Local);
        w.session.start().await.unwrap();
        // Enough text for a first suggestion, in an utterance that is still open.
        said(&w.socket.lock().unwrap().clone().unwrap(), &"We ship in May and need a price. ".repeat(4), "them", false);
        let (session, chat, suggestions) = (w.session.clone(), w.chat.clone(), w.suggestions.clone());
        let heard = json!({ "text": "What is your price?", "speaker": null, "channel": "them", "timestamp": 0.0 });
        on_a_plain_thread(move || crate::app::utterance_heard(&heard, &session, &chat, &suggestions));
        // Suggestions wait two seconds for more words.
        until("both requests", || w.server.requests().len() == 2).await;
        let sent = w.server.requests();
        assert!(sent.iter().any(|r| r.contains("Heard in the meeting: \\\"What is your price?")));
        assert!(sent.iter().any(|r| r.contains("NEW since your last suggestions")));
    }

    #[tokio::test]
    async fn what_a_new_question_carries_follows_the_sessions() {
        let w = wired();
        w.session.deps.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        let start = |private: bool| {
            keep_local(&w.session, private);
            w.session.start()
        };

        // A normal meeting: questions about it keep working until the next one starts.
        start(false).await.unwrap();
        w.hear("The launch is in May");
        w.ask("When is it?").await;
        let first = w.number();
        w.session.emit_state(); // the same status again
        w.session.pause();
        w.session.resume();
        w.session.finish().await;
        let after = w.ask("Who owns it?").await;
        assert!(after.contains("The launch is in May") && after.contains("When is it?"));
        assert_eq!(w.number(), first);

        // A private one: neither the meeting before it nor, once it ended, the meeting itself.
        start(true).await.unwrap();
        w.hear("The salary is confidential");
        let during = w.ask("What was the number?").await;
        assert!(during.contains("The salary is confidential"));
        assert!(!during.contains("The launch is in May") && !during.contains("Who owns it?"));
        w.session.finish().await;
        let after = w.ask("Write a mail").await;
        assert!(!after.contains("The salary is confidential") && !after.contains("What was the number?"), "{after}");

        // Discarded instead of finished: the same.
        start(true).await.unwrap();
        w.ask("Another secret").await;
        w.session.cancel();
        assert!(!w.ask("Write a letter").await.contains("Another secret"));
    }

    #[tokio::test]
    async fn a_new_session_starts_clean_even_when_the_end_of_the_last_one_was_missed() {
        let suggested = r#"{"topic":"Launch","context":"May launch","questions":["Who owns the launch?"]}"#;
        let w = wired_replying(vec![Reply::Text("**Noted.**"), Reply::Text(suggested), Reply::Text("**Noted.**")], |_, _, _, _| {});
        w.session.deps.settings.update(&json!({ "autoAnswer": "off", "suggestions": true }), Origin::Local);
        w.session.start().await.unwrap();
        w.hear("The launch is in May");
        w.ask("When is it?").await;
        let first = w.number();
        w.suggestions.clone().refresh().await;
        assert_eq!(w.suggestions.state()["topic"], "Launch");

        // Finish and the next start follow so fast that the listener only ever sees a running session.
        w.late.store(true, Ordering::SeqCst);
        w.session.finish().await;
        w.late.store(false, Ordering::SeqCst);
        w.session.start().await.unwrap();

        assert_eq!(w.suggestions.state(), json!({ "topic": "", "items": [], "updating": false }));
        let sent = w.ask("And now?").await;
        assert!(!sent.contains("The launch is in May") && !sent.contains("When is it?") && !sent.contains("Noted."), "{sent}");
        assert_eq!(w.number(), first + 1, "one new session, counted once");
    }

    #[test]
    fn the_window_counts_back_from_the_last_words() {
        let said = |minute: usize, chars: usize| {
            let text = format!("{:.<chars$}", format!("minute {minute} "));
            Segment { text, timestamp: minute as f64 * 60_000.0, confidence: 1.0, ..Default::default() }
        };
        let hour: Vec<Segment> = (0..=60).map(|i| said(i, 900)).collect();
        // The timestamps are from 1970: the window is measured from the newest segment, not from the clock.
        assert!(!format_transcript(recent_segments(&hour, 5, 4000)).contains("minute 20 "));
        assert!(format_transcript(recent_segments(&hour, 60, 4000)).contains("minute 20 "));
        assert_eq!(recent_segments(&hour, 5, 4000).len(), 6, "minutes 55 to 60, both ends included");
        // Little was said in that time: further back, in whole segments, until there is enough.
        assert_eq!(recent_segments(&hour, 5, 7000).len(), 8);

        let short: Vec<Segment> = (0..10).map(|i| said(i * 5, 100)).collect();
        assert_eq!(recent_segments(&short, 5, 4000).len(), 10);

        // Characters are counted, not bytes.
        let turkish: Vec<Segment> = (0..10).map(|i| Segment { text: "ş".repeat(100), ..said(i * 10, 100) }).collect();
        assert_eq!(recent_segments(&turkish, 5, 300).len(), 3);
        assert!(recent_segments(&[], 5, 4000).is_empty());
    }

    #[tokio::test]
    async fn turning_the_switch_on_midway_moves_the_text_file() {
        let (session, socket, _m) = setup();
        let root = std::env::temp_dir().join(format!("meetingly-move-{}-{}", std::process::id(), crate::chat::new_id()));
        let (documents, private) = (root.join("documents"), root.join("private"));
        let autosave = TranscriptAutosave::new(documents.clone(), private.clone());
        let s = session.clone();
        autosave.set_draft(Arc::new(move || s.draft()));
        let names = |dir: &std::path::Path| std::fs::read_dir(dir).map(|d| d.map(|e| e.unwrap().file_name()).collect::<Vec<_>>()).unwrap_or_default();

        session.start().await.unwrap();
        said(&socket.lock().unwrap().clone().unwrap(), "The salary is confidential", "them", true);
        autosave.save();
        assert_eq!(names(&documents).len(), 1);
        assert!(!private.exists(), "the private folder appears only when a private transcript is written");

        keep_local(&session, true);
        keep_local(&session, false);
        autosave.save(); // no new words
        assert_eq!((names(&documents).len(), names(&private).len()), (0, 1));

        let meeting = session.finish().await.unwrap();
        let file = autosave.finish_now(&meeting).unwrap();
        assert!(file.starts_with(&private));
        assert_eq!((names(&documents).len(), names(&private).len()), (0, 1));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn turning_private_midway_saves_at_once_and_only_then() {
        let (session, socket, _m) = setup();
        let root = std::env::temp_dir().join(format!("meetingly-once-{}-{}", std::process::id(), crate::chat::new_id()));
        let (documents, private) = (root.join("documents"), root.join("private"));
        let autosave = TranscriptAutosave::new(documents.clone(), private.clone());
        let s = session.clone();
        autosave.set_draft(Arc::new(move || s.draft()));
        let files = |dir: &std::path::Path| std::fs::read_dir(dir).map(|d| d.map(|e| e.unwrap().path()).collect::<Vec<_>>()).unwrap_or_default();
        let current = || socket.lock().unwrap().clone().unwrap();
        let switch = |on: bool| {
            session.deps.settings.update(&json!({ "keepMeetingsLocal": on }), Origin::Local);
            autosave.follow_privacy(&session); // the settings listener in App::start
        };

        session.start().await.unwrap();
        said(&current(), "The salary is confidential", "them", true);
        autosave.save();
        switch(true);
        assert_eq!((files(&documents).len(), files(&private).len()), (0, 1), "moved without waiting for the next minute");

        said(&current(), "More words", "them", true);
        switch(true); // any later settings change
        assert!(!std::fs::read_to_string(&files(&private)[0]).unwrap().contains("More words"), "only the change to private writes");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_new_session_leaves_the_file_of_an_unfinished_one() {
        let (session, socket, _m) = setup();
        let root = std::env::temp_dir().join(format!("meetingly-idle-{}-{}", std::process::id(), crate::chat::new_id()));
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let d = session.clone();
        autosave.set_draft(Arc::new(move || d.draft()));
        let texts = || {
            let mut all: Vec<String> = std::fs::read_dir(root.join("documents")).unwrap().map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap()).collect();
            all.sort();
            all
        };
        let current = || socket.lock().unwrap().clone().unwrap();

        session.start().await.unwrap();
        said(&current(), "Session A words", "them", true);
        autosave.save();
        session.state.lock().unwrap().status = "idle".into(); // the engine gave up: no Finish, no Discard

        // Session B is discarded before its first save: A's file is not B's to remove.
        session.start().await.unwrap();
        said(&current(), "Discarded words", "them", true);
        let id = session.state.lock().unwrap().meeting_id.clone();
        session.cancel();
        autosave.discard(&id);
        assert_eq!(texts().len(), 1);

        session.start().await.unwrap();
        said(&current(), "Session B words", "them", true);
        said(&current(), "and more of them", "them", true);
        autosave.save();
        let all = texts();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|t| t.contains("Session A words")) && all.iter().any(|t| t.contains("Session B words")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The speech worker reports, and the global shortcuts arrive, on threads that are not tokio's.
    fn on_a_plain_thread(f: impl FnOnce() + Send + 'static) {
        std::thread::spawn(f).join().expect("no panic on a plain thread");
    }

    /// The limit is for something that never comes, and not for a computer that is busy.
    pub(crate) async fn until(what: &str, done: impl Fn() -> bool) {
        let begun = Instant::now();
        while !done() {
            assert!(begun.elapsed() < Duration::from_secs(60), "waited a minute for {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn an_engine_that_closes_on_its_own_is_reconnected() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        let first = socket.lock().unwrap().clone().unwrap();
        let closed = first.clone();
        on_a_plain_thread(move || (closed.sink)(SocketEvent::Close { code: 1006, reason: "gone".into(), by_us: false }));
        assert!(session.state()["notice"].as_str().unwrap().contains("reconnecting (1/5)"));
        until("the new engine", || session.state()["notice"].is_null()).await;
        let second = socket.lock().unwrap().clone().unwrap();
        assert!(!Arc::ptr_eq(&first, &second) && second.is_open());
    }

    #[tokio::test]
    async fn a_listener_that_comes_late_leaves_the_next_meeting_its_sound() {
        // As in App::wire_events and "audio:start". That the page opens the microphone of each session is in tests/sessions.test.ts.
        let (session, _, _m) = setup();
        let deps = ChatDeps {
            settings: session.deps.settings.clone(),
            llm: Arc::new(Llm::new(session.deps.settings.clone())),
            session: session.clone(),
            capture: Arc::new(|| Box::pin(async { Err::<Capture, _>("no screen".to_string()) })),
            hide_for_capture: None,
            can_auto_answer: None,
            documents: None,
        };
        let chat = ChatService::new(deps);
        let suggestions = SuggestionService::new(session.deps.settings.clone(), Arc::new(Llm::new(session.deps.settings.clone())), session.clone(), chat.clone());
        let (follower, sound) = (Arc::new(crate::app::SessionFollower::default()), Arc::new(crate::audio_capture::CurrentCapture::default()));
        let told = Arc::new(Mutex::new(vec![]));
        let (late, go_on) = std::sync::mpsc::channel::<()>();
        let (late, stood_still) = (Mutex::new(Some(late)), Arc::new(AtomicBool::new(false)));
        let (s, f, audio, log, still) = (Arc::downgrade(&session), follower.clone(), sound.clone(), told.clone(), stood_still.clone());
        let go_on = Mutex::new(go_on);
        session.events.on("state", move |state| {
            // The first listener that hears of the end stands still until the next meeting records.
            if state["status"] == "idle" && !still.swap(true, Ordering::SeqCst) {
                let _ = go_on.lock().unwrap().recv();
            }
            let session = s.upgrade().unwrap();
            f.changed(&session, &chat, &suggestions, &audio);
            f.tell(&session, |state| log.lock().unwrap().push(state["status"].as_str().unwrap().to_string()));
        });
        let listen = |number: f64| {
            let (capture, runs) = crate::audio_capture::tests::idle_capture();
            assert!(sound.begin(number));
            sound.set(number, session.newest_is_over().0, capture);
            runs
        };
        session.start().await.unwrap();
        let first = listen(1.0);
        let s = session.clone();
        let ending = std::thread::spawn(move || drop(s.cancel()));
        until("the end", || stood_still.load(Ordering::SeqCst)).await;
        session.start().await.unwrap();
        let second = listen(2.0);
        drop(late.lock().unwrap().take());
        ending.join().unwrap();
        assert!(!first() && second(), "the new meeting is heard");
        assert_eq!(told.lock().unwrap().last().map(String::as_str), Some("recording"), "and the page knows that it runs");
        session.cancel();
        assert!(!second());
        assert_eq!(told.lock().unwrap().last().map(String::as_str), Some("idle"));
    }

    #[tokio::test]
    async fn a_new_engine_in_the_middle_of_a_meeting_costs_no_word() {
        for way in ["another language", "reconnected", "resumed"] {
            let (session, socket, _m) = setup();
            let heard = Arc::new(Mutex::new(vec![]));
            let log = heard.clone();
            session.events.on("utterance", move |u| log.lock().unwrap().push(u["text"].as_str().unwrap().to_string()));
            session.start().await.unwrap();
            let first = socket.lock().unwrap().clone().unwrap();
            said(&first, "The offer is ready.", "you", true);
            live_from(&first, "And the price is forty two thousand", "them");
            // A finished sentence still waits for its second pass. Closed, the engine forgets it.
            let (s, me, waits) = (Arc::downgrade(&first), Arc::downgrade(&session), AtomicBool::new(true));
            *first.at_the_end.lock().unwrap() = Some(Arc::new(move || {
                let closing = me.upgrade().unwrap().state.try_lock().is_err();
                if waits.swap(false, Ordering::SeqCst) && !closing {
                    said(&s.upgrade().unwrap(), "I can send it today.", "you", true);
                }
            }));
            match way {
                "another language" => {
                    session.deps.settings.update(&json!({ "audioLanguage": "tr" }), Origin::Local);
                    session.sync_engine();
                }
                "reconnected" => {
                    first.open.store(false, Ordering::SeqCst);
                    (first.sink)(SocketEvent::Close { code: 1006, reason: "gone".into(), by_us: false });
                }
                _ => {
                    lose_for_good(&session, &first);
                    session.resume();
                }
            }
            until("the new engine", || !Arc::ptr_eq(socket.lock().unwrap().as_ref().unwrap(), &first) && session.state()["connected"] == true).await;
            said(&socket.lock().unwrap().clone().unwrap(), "Is that too much?", "them", true);
            let all = ["The offer is ready.", "I can send it today.", "And the price is forty two thousand", "Is that too much?"];
            assert_eq!(*heard.lock().unwrap(), all, "{way}: the answers hear it too");
            let meeting = session.finish().await.unwrap();
            assert_eq!(meeting.transcript.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), all, "{way}");
        }
    }

    #[tokio::test]
    async fn a_second_model_that_arrives_during_a_meeting_joins_between_two_sentences() {
        use crate::asr_model::{AsrModel, RefineModels, ASR_MODEL, PARAKEET};
        let dir = crate::test_dir::test_dir("session-second");
        let socket = LastSocket::default();
        let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "1".into(), platform: "win32".into(), locale: "en".into() }));
        let session = RecordingSession::new(SessionDeps {
            settings: settings.clone(),
            meetings: Arc::new(MeetingStore::new(dir.join("meetings.json"))),
            asr_model: Some(AsrModel::new(dir.clone(), &ASR_MODEL)),
            refine: Some(RefineModels::new(dir.clone(), Arc::new(|_| {}))),
            cloud_transcription: Arc::new(|| true),
            on_storing: None,
            on_finished: None,
            on_discarded: None,
            on_started: None,
            on_sound: None,
            on_sound_end: None,
            names: None,
            create_socket: Some(fake_sockets(socket.clone())),
        });
        let engine = || socket.lock().unwrap().clone().unwrap();
        session.second_model_arrived().await; // no meeting
        session.start().await.unwrap();
        let first = engine();
        live_from(&first, "The price is", "them");

        std::fs::File::create(dir.join(PARAKEET.file)).unwrap().set_len(PARAKEET.bytes).unwrap();
        let joins = {
            let session = session.clone();
            tokio::spawn(async move { session.second_model_arrived().await })
        };
        tokio::time::sleep(SETTLE_CHECK * 3).await;
        assert!(Arc::ptr_eq(&engine(), &first), "somebody speaks");
        said(&first, "The price is forty.", "them", true);
        joins.await.unwrap();
        until("the engine with the second model", || !Arc::ptr_eq(&engine(), &first) && session.state()["connected"] == true).await;
        let second = engine();
        said(&second, "And it starts in May.", "them", true);
        // From now on it has everything.
        session.second_model_arrived().await;
        session.sync_engine();
        assert!(Arc::ptr_eq(&engine(), &second));
        // This engine is a program on the computer, so nobody is told of a connection.
        second.open.store(false, Ordering::SeqCst);
        (second.sink)(SocketEvent::Close { code: 1, reason: "gone".into(), by_us: false });
        assert_eq!(session.state()["notice"], "Speech recognition stopped, restarting (1/5)…");
        lose_for_good(&session, &second);
        assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: The price is forty. And it starts in May.");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn sound_waits_for_an_engine_that_is_not_ready() {
        let (session, engines, _m) = SlowEngines::setup();
        let sound = |n: u8| session.send_audio(&[n; 4]);
        let got = |engine: usize| engines.get(engine).audio.lock().unwrap().chunks(4).map(|c| c[0]).collect::<Vec<_>>();
        sound(9); // nobody listens yet

        // The first engine starts.
        let start = engines.connecting(&session, false).await;
        (1..=2).for_each(sound);
        assert!(got(0).is_empty());
        engines.report(0, Ok(())).await;
        start.await.unwrap().unwrap();
        sound(3);
        assert_eq!(got(0), [1, 2, 3]);

        // It is lost, and another one takes its place.
        engines.lose();
        (4..=5).for_each(sound);
        until("the next engine", || engines.count() == 2).await;
        sound(6);
        engines.report(1, Ok(())).await;
        until("the sound", || got(1) == [4, 5, 6]).await;
        sound(7);
        assert_eq!((got(0), got(1)), (vec![1, 2, 3], vec![4, 5, 6, 7]));

        // Paused, nothing is kept. The next meeting gets nothing of this one either.
        session.pause();
        sound(8);
        session.resume();
        engines.lose();
        sound(9);
        session.cancel();
        let start = engines.connecting(&session, false).await;
        engines.report(engines.count() - 1, Ok(())).await;
        start.await.unwrap().unwrap();
        assert_eq!((got(1), got(engines.count() - 1)), (vec![4, 5, 6, 7], vec![]));
        session.cancel();

        // What is said before a practice begins is no answer.
        let start = engines.connecting(&session, true).await;
        sound(1);
        engines.report(engines.count() - 1, Ok(())).await;
        start.await.unwrap().unwrap();
        assert!(got(engines.count() - 1).is_empty());
        session.end_practice();
    }

    impl SlowEngines {
        /// The sound that was handed on. All of it was the newest meeting's.
        fn kept(&self, session: &RecordingSession) -> Vec<u8> {
            let id = session.state.lock().unwrap().meeting_id.clone();
            let kept = self.2.lock().unwrap();
            assert!(kept.iter().all(|(meeting, _)| *meeting == id));
            kept.iter().flat_map(|(_, pcm16)| pcm16.clone()).collect()
        }
        /// The newest engine is ready.
        async fn ready(&self) {
            self.report(self.count() - 1, Ok(())).await;
        }
    }

    const SECOND: usize = 16_000 * 4;

    /// The capture delivers these seconds, a tenth at a time. Each has its number in it.
    fn capture(session: &RecordingSession, seconds: std::ops::Range<u8>) {
        for second in seconds {
            (0..10).for_each(|_| session.send_audio(&[second; SECOND / 10]));
        }
    }

    /// The engine has finished a sentence and says where in its sound it was.
    fn said_at(engine: &FakeSocket, from: f64, to: f64) {
        said_between(engine, "The price is forty.", "them", from, to);
    }

    /// Where the last line is on the session's clock.
    fn last_place(session: &RecordingSession) -> (Option<f64>, Option<f64>) {
        session.state.lock().unwrap().segments.last().map(|s| (s.from, s.to)).unwrap()
    }

    #[tokio::test]
    async fn a_line_knows_where_in_the_sound_it_is() {
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        let shown = Arc::new(Mutex::new(vec![]));
        let log = shown.clone();
        session.events.on("transcript", move |e| log.lock().unwrap().push((e["from"].clone(), e["to"].clone())));
        capture(&session, 0..10);
        said_at(&engines.get(0), 2000.0, 3500.0);
        assert_eq!(last_place(&session), (Some(2000.0), Some(3500.0)));
        // An engine that does not tell, such as Deepgram.
        said(&engines.get(0), "And now?", "them", true);
        assert_eq!(last_place(&session), (None, None));
        assert_eq!(*shown.lock().unwrap(), [(json!(2000.0), json!(3500.0)), (Value::Null, Value::Null)]);
        let saved = session.finish().await.unwrap();
        assert_eq!((saved.transcript[0].from, saved.transcript[0].to), (Some(2000.0), Some(3500.0)));
        // The next meeting has a clock of its own.
        engines.recording(&session).await;
        capture(&session, 0..5);
        said_at(&engines.get(1), 1000.0, 2000.0);
        assert_eq!(last_place(&session), (Some(1000.0), Some(2000.0)));
    }

    #[tokio::test]
    async fn a_new_engine_goes_on_at_the_clock() {
        // Nothing was heard until it was there, or 3 s have waited for it.
        for waited in [0, 3] {
            let (session, engines, _m) = SlowEngines::setup();
            engines.recording(&session).await;
            capture(&session, 0..20);
            engines.lose();
            capture(&session, 20..20 + waited);
            until("the next engine", || engines.count() == 2).await;
            engines.ready().await;
            capture(&session, 20 + waited..30);
            said_at(&engines.get(1), 1000.0, 2000.0);
            assert_eq!(last_place(&session), (Some(21_000.0), Some(22_000.0)), "{waited} s waited");
            assert_eq!(engines.kept(&session).chunks(SECOND).map(|second| second[0]).collect::<Vec<_>>(), (0..30).collect::<Vec<_>>());
        }
    }

    #[tokio::test]
    async fn the_last_words_of_an_engine_count_from_its_own_beginning() {
        // Another language: the old engine finishes its sentence while new sound already waits for the next one.
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        capture(&session, 0..10);
        let first = engines.get(0);
        let done = first.has_last_words();
        session.deps.settings.update(&json!({ "audioLanguage": "tr" }), Origin::Local);
        session.sync_engine();
        until("the old engine to be asked", || !first.finished.lock().unwrap().is_empty()).await;
        capture(&session, 10..12);
        // It adds silence to end the sentence. That is not in its sound, and what waits is the next one's.
        said_at(&first, 8000.0, 11_600.0);
        assert_eq!(last_place(&session), (Some(8000.0), Some(10_000.0)));
        done.send(()).unwrap();
        until("the next engine", || engines.count() == 2).await;
        capture(&session, 12..14);
        engines.ready().await;
        said_at(&engines.get(1), 0.0, 2500.0);
        assert_eq!(last_place(&session), (Some(10_000.0), Some(12_500.0)));
    }

    #[tokio::test]
    async fn sound_that_waited_for_the_engine_counts_from_where_it_was_heard() {
        // The engine gets the newest minute. What was thrown away before it is on the clock and is kept, too.
        for (waited, thrown_away) in [(5, 0.0), (75, 15_000.0)] {
            let (session, engines, _m) = SlowEngines::setup();
            let start = engines.connecting(&session, false).await;
            capture(&session, 0..waited);
            engines.ready().await;
            start.await.unwrap().unwrap();
            capture(&session, waited..80);
            said_at(&engines.get(0), 1000.0, 2000.0);
            assert_eq!(last_place(&session), (Some(thrown_away + 1000.0), Some(thrown_away + 2000.0)));
            assert_eq!(engines.kept(&session).len(), 80 * SECOND);
            session.cancel();
        }
    }

    #[tokio::test]
    async fn a_pause_is_not_on_the_clock() {
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        capture(&session, 0..10);
        session.pause();
        capture(&session, 50..55);
        session.resume();
        capture(&session, 10..20);
        said_at(&engines.get(0), 11_000.0, 12_000.0);
        assert_eq!(last_place(&session), (Some(11_000.0), Some(12_000.0)));
        let kept = engines.kept(&session);
        assert_eq!((kept.len(), kept.iter().all(|second| *second < 20)), (20 * SECOND, true));
        // Nor is what comes after the press on Finish.
        session.finish().await.unwrap();
        capture(&session, 20..25);
        assert_eq!(engines.kept(&session).len(), 20 * SECOND);
    }

    #[tokio::test]
    async fn the_picture_hears_which_meeting_it_belongs_to_and_where_its_clock_is() {
        let (session, engines, _m) = SlowEngines::setup();
        assert_eq!(session.heard(), None);
        engines.recording(&session).await;
        let heard = || session.heard().map(|heard| (heard.ms, heard.runs));
        let meeting = session.heard().unwrap().meeting;
        capture(&session, 0..10);
        said_at(&engines.get(0), 1000.0, 2000.0);
        assert_eq!(heard(), Some((10_000, true)));
        session.pause();
        capture(&session, 50..55);
        assert_eq!(heard(), Some((10_000, false)), "a pause is not on the clock");
        session.resume();
        assert!(heard().unwrap().1, "the sound waits for the new engine, and the picture goes on");
        capture(&session, 10..20);
        assert_eq!((heard(), session.heard().unwrap().meeting), (Some((20_000, true)), meeting.clone()));
        assert_eq!(session.finish().await.unwrap().id, meeting, "the id in the archive");
        assert_eq!(session.heard(), None);
    }

    #[tokio::test]
    async fn a_line_whose_times_cannot_be_right_is_kept_without_them() {
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        capture(&session, 0..20);
        let shown = Arc::new(Mutex::new(vec![]));
        let log = shown.clone();
        session.events.on("transcript", move |e| log.lock().unwrap().push(e["from"].is_null() && e["to"].is_null()));
        let line = |side: &str, from: f64, to: f64| {
            (engines.get(0).sink)(SocketEvent::Transcript(TranscriptEvent { text: "Yes.".into(), is_final: true, channel: Some(side.into()), from: Some(from), to: Some(to), ..Default::default() }));
            last_place(&session)
        };
        let (kept, none) = (|from, to| (Some(from), Some(to)), (None, None));
        assert_eq!(line("them", 1000.0, 4000.0), kept(1000.0, 4000.0));
        assert_eq!(line("you", 2000.0, 3000.0), kept(2000.0, 3000.0), "the two sides speak at the same time");
        assert_eq!(line("them", 9000.0, 6000.0), none, "it ends before it begins");
        assert_eq!(line("them", 3500.0, 6000.0), none, "it begins in the line before it");
        assert_eq!(line("them", 500.0, 900.0), none, "it goes backwards");
        assert_eq!(line("them", 4000.0, 6000.0), kept(4000.0, 6000.0), "the last one with times counts");
        assert_eq!(*shown.lock().unwrap(), [false, false, true, true, true, false], "the page is told the same");
        assert_eq!(session.finish().await.unwrap().transcript.len(), 6, "and no words are lost");
    }

    #[tokio::test]
    async fn a_practice_hands_on_no_sound() {
        let (session, engines, _m) = SlowEngines::setup();
        let start = engines.connecting(&session, true).await;
        engines.ready().await;
        start.await.unwrap().unwrap();
        capture(&session, 0..3);
        session.set_muted(true);
        capture(&session, 3..6);
        said_at(&engines.get(0), 4000.0, 5000.0);
        assert!(engines.2.lock().unwrap().is_empty());
        session.end_practice();
        assert_eq!(session.practised_from(0)[0].from, Some(4000.0));
    }

    #[tokio::test]
    async fn whoever_keeps_the_sound_hears_of_every_end_of_a_meeting_once() {
        // The meeting, whether it is kept, whether the archive had it by then, and how many pieces had come.
        type Ends = Arc<Mutex<Vec<(String, bool, bool, usize)>>>;
        let ends = Ends::default();
        let (log, engines, archive) = (ends.clone(), Arc::new(Mutex::new(SlowEngines::default())), Arc::new(Mutex::new(None::<Arc<MeetingStore>>)));
        let (sound, meetings_now) = (engines.clone(), archive.clone());
        let on_sound_end: OnSoundEnd = Arc::new(move |id, kept| {
            let stored = meetings_now.lock().unwrap().as_ref().unwrap().get(id).is_some();
            let pieces = sound.lock().unwrap().2.lock().unwrap().iter().filter(|(of, _)| of == id).count();
            log.lock().unwrap().push((id.to_string(), kept, stored, pieces));
        });
        let (session, e, meetings) = SlowEngines::setup_ending(Some(on_sound_end));
        *engines.lock().unwrap() = e.clone();
        *archive.lock().unwrap() = Some(meetings.clone());
        let id = || session.state.lock().unwrap().meeting_id.clone();

        // Finish.
        e.recording(&session).await;
        capture(&session, 0..1);
        said_at(&e.get(0), 0.0, 500.0);
        let first = id();
        assert!(ends.lock().unwrap().is_empty());
        session.finish().await.unwrap();
        assert_eq!(std::mem::take(&mut *ends.lock().unwrap()), [(first, true, false, 10)], "its file is closed before the archive has it");

        // Finish when nothing was said, and Discard, also before the engine is ready.
        for way in ["nothing was said", "discarded", "discarded early"] {
            let start = e.connecting(&session, false).await;
            if way != "discarded early" {
                e.ready().await;
            }
            capture(&session, 0..1);
            if way == "nothing was said" { assert_eq!(session.finish().await, None) } else { drop(session.cancel()) }
            if way == "discarded early" {
                e.ready().await;
            }
            start.await.unwrap().unwrap();
            assert_eq!(std::mem::take(&mut *ends.lock().unwrap()), [(id(), false, false, 10)], "{way}");
        }

        // The first engine does not start.
        let start = e.connecting(&session, false).await;
        capture(&session, 0..1);
        e.report(e.count() - 1, Err("no model".into())).await;
        start.await.unwrap().unwrap_err();
        assert_eq!(std::mem::take(&mut *ends.lock().unwrap()), [(id(), false, false, 10)], "the first engine");

        // A later one: the meeting goes on.
        e.recording(&session).await;
        capture(&session, 0..1);
        session.pause();
        e.lose();
        let before = e.count();
        session.resume();
        until("the next engine", || e.count() > before).await;
        e.report(before, Err("no model".into())).await;
        assert_eq!((session.status().as_str(), ends.lock().unwrap().len()), ("paused", 0));
        session.cancel();
        ends.lock().unwrap().clear();

        // A practice, whose sound nobody got.
        for fails in [true, false] {
            let start = e.connecting(&session, true).await;
            e.report(e.count() - 1, if fails { Err("no model".into()) } else { Ok(()) }).await;
            assert_eq!(start.await.unwrap().is_err(), fails);
            session.cancel();
        }
        assert!(ends.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_clock_counts_whole_samples_and_no_line_ends_after_it() {
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        capture(&session, 0..2);
        (0..3).for_each(|_| session.send_audio(&[7; 6])); // a sample of both sides, and one of the first side alone
        let whole = 2 * SECOND + 3 * 4;
        assert_eq!((engines.kept(&session).len(), engines.get(0).audio.lock().unwrap().len()), (whole, whole));
        // The engine adds silence to end a sentence. It is not in the sound.
        said_at(&engines.get(0), 1000.0, 3600.0);
        assert_eq!(last_place(&session), (Some(1000.0), Some(2000.0)));
    }

    #[test]
    fn sound_is_handed_on_in_order_and_before_the_session_ends() {
        // Two captures at once, as when the microphone is changed, and somebody who is slow to take the sound.
        let slot: Arc<Mutex<Weak<RecordingSession>>> = Arc::default();
        let (kept, s) = (Arc::new(Mutex::new(vec![])), slot.clone());
        let log = kept.clone();
        let on_sound: OnSound = Arc::new(move |_, pcm16| {
            let session = s.lock().unwrap().upgrade().unwrap();
            let free = |_| {
                std::thread::sleep(Duration::from_millis(1));
                session.state.try_lock().ok().map(|st| st.clock)
            };
            let clock = (0..500).find_map(free).expect("the session is not held up");
            log.lock().unwrap().push((clock, pcm16[0]));
        });
        let thrown_away = Arc::new(Mutex::new(None));
        let (at_the_end, taken) = (thrown_away.clone(), kept.clone());
        let on_discarded: Hook = Some(Arc::new(move || *at_the_end.lock().unwrap() = Some(taken.lock().unwrap().len())));
        let last = LastSocket::default();
        let (session, _m) = setup_engines(None, on_discarded, Some(on_sound), fake_sockets(last.clone()));
        *slot.lock().unwrap() = Arc::downgrade(&session);
        tauri::async_runtime::block_on(session.start()).unwrap();
        let capture = |n: u8| {
            let session = session.clone();
            std::thread::spawn(move || {
                while session.status() == "recording" {
                    session.send_audio(&[n; 4]);
                }
                session.send_audio(&[n; 4]); // it notices the end a little late
            })
        };
        let captures = [capture(1), capture(2)];
        while kept.lock().unwrap().len() < 20 {
            std::thread::sleep(Duration::from_millis(1));
        }
        session.cancel();
        captures.into_iter().for_each(|c| c.join().unwrap());

        let kept = kept.lock().unwrap().clone();
        assert_eq!(kept.iter().map(|(clock, _)| *clock).collect::<Vec<_>>(), (1..=kept.len() as u64).collect::<Vec<_>>());
        assert_eq!(*thrown_away.lock().unwrap(), Some(kept.len()), "nothing comes after Discard has thrown everything away");
        let engine: Vec<u8> = last.lock().unwrap().clone().unwrap().audio.lock().unwrap().chunks(4).map(|c| c[0]).collect();
        assert_eq!(engine, kept.iter().map(|(_, n)| *n).collect::<Vec<_>>(), "the engine hears the same");
    }

    #[tokio::test]
    async fn a_piece_on_its_way_reaches_the_old_engine_before_that_finishes() {
        // Somebody takes the sound slowly, and the language changes meanwhile.
        let (arrived, has_arrived) = std::sync::mpsc::channel();
        let (go, may_go) = std::sync::mpsc::channel::<()>();
        let (arrived, may_go) = (Mutex::new(arrived), Mutex::new(may_go));
        let on_sound: OnSound = Arc::new(move |_, _| {
            let _ = arrived.lock().unwrap().send(());
            let _ = may_go.lock().unwrap().recv_timeout(Duration::from_secs(5));
        });
        let last = LastSocket::default();
        let (session, _m) = setup_engines(None, None, Some(on_sound), fake_sockets(last.clone()));
        session.start().await.unwrap();
        let first = last.lock().unwrap().clone().unwrap();
        let s = session.clone();
        let capture = std::thread::spawn(move || s.send_audio(&[1; 4]));
        has_arrived.recv().unwrap();
        session.deps.settings.update(&json!({ "audioLanguage": "tr" }), Origin::Local);
        session.sync_engine();
        until("the change", || session.state.lock().unwrap().opening || !first.finished.lock().unwrap().is_empty()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(first.finished.lock().unwrap().is_empty(), "told that no more comes, it would not take this in");
        go.send(()).unwrap();
        capture.join().unwrap();
        until("the next engine", || !Arc::ptr_eq(last.lock().unwrap().as_ref().unwrap(), &first)).await;
        assert_eq!((first.audio.lock().unwrap().len(), first.finished.lock().unwrap().len()), (4, 1));
    }

    #[tokio::test]
    async fn the_old_engine_finishes_what_it_has_heard_while_new_sound_waits_for_the_next() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        let first = socket.lock().unwrap().clone().unwrap();
        session.send_audio(&[1; 4]);
        // Somebody speaks, and the live model has no words for it.
        let done = first.has_last_words();
        session.deps.settings.update(&json!({ "audioLanguage": "tr" }), Origin::Local);
        session.sync_engine();
        until("the old engine to be asked", || !first.finished.lock().unwrap().is_empty()).await;
        session.send_audio(&[2; 4]);
        said(&first, "The price is forty.", "them", true);
        done.send(()).unwrap();
        until("the new engine", || !Arc::ptr_eq(socket.lock().unwrap().as_ref().unwrap(), &first) && session.state()["connected"] == true).await;
        let second = socket.lock().unwrap().clone().unwrap();
        until("the sound", || !second.audio.lock().unwrap().is_empty()).await;
        assert_eq!((first.audio.lock().unwrap().clone(), second.audio.lock().unwrap().clone()), (vec![1; 4], vec![2; 4]));
        assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: The price is forty.");
    }

    #[tokio::test]
    async fn finish_gives_an_engine_that_is_about_to_be_ready_the_sound_that_waits_for_it() {
        for ready in [true, false] {
            let (session, engines, _m) = SlowEngines::setup();
            engines.recording(&session).await;
            said(&engines.get(0), "The price is forty.", "them", true);
            engines.lose();
            until("the next engine", || engines.count() == 2).await;
            session.send_audio(&[7; 4]);
            let (s, began) = (session.clone(), Instant::now());
            let finish = tokio::spawn(async move { s.finish().await });
            tokio::time::sleep(Duration::from_millis(50)).await;
            if ready {
                engines.report(1, Ok(())).await;
            }
            let meeting = finish.await.unwrap().unwrap();
            assert_eq!(meeting.full_transcript_text, "Them: The price is forty.");
            assert_eq!(engines.get(1).audio.lock().unwrap().len(), if ready { 4 } else { 0 });
            assert_eq!(engines.get(1).finished.lock().unwrap().len(), 1, "and it finishes the sentence");
            assert!(began.elapsed() < FINISH_LIMIT, "{:?}", began.elapsed());
        }
    }

    #[tokio::test]
    async fn finish_does_not_overtake_the_sound_on_its_way_into_the_engine() {
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        said(&engines.get(0), "The price is forty.", "them", true);
        engines.lose();
        until("the next engine", || engines.count() == 2).await;
        session.send_audio(&[7; 4]);
        // The engine is ready, and takes its time to take the sound in.
        let engine = engines.get(1);
        let slow = engine.audio.lock().unwrap();
        engines.0.lock().unwrap()[1].1.take().unwrap().send(Ok(())).unwrap();
        until("the sound to be on its way", || session.state.lock().unwrap().handing_over).await;
        let s = session.clone();
        let finish = tokio::spawn(async move { s.finish().await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(engine.finished.lock().unwrap().is_empty(), "told that no more comes, it would not take this in");
        drop(slow);
        finish.await.unwrap().unwrap();
        assert_eq!((engine.audio.lock().unwrap().len(), engine.finished.lock().unwrap().len()), (4, 1));
    }

    #[tokio::test]
    async fn an_engine_that_never_comes_does_not_fill_the_memory() {
        let (session, engines, _m) = SlowEngines::setup();
        let start = engines.connecting(&session, false).await;
        let second = 16_000 * 4;
        (0..70u8).for_each(|n| session.send_audio(&vec![n; second]));
        engines.report(0, Ok(())).await;
        start.await.unwrap().unwrap();
        let audio = engines.get(0).audio.lock().unwrap().clone();
        assert_eq!((audio.len(), audio[0], audio[audio.len() - 1]), (60 * second, 10, 69), "the newest minute");
        session.cancel();
    }

    #[tokio::test]
    async fn the_listen_shortcut_resumes_after_the_engine_is_gone() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        session.pause();
        let first = socket.lock().unwrap().clone().unwrap();
        first.close();
        let s = session.clone();
        on_a_plain_thread(move || {
            s.resume();
        });
        until("recording", || session.status() == "recording").await;
        let second = socket.lock().unwrap().clone().unwrap();
        assert!(!Arc::ptr_eq(&first, &second) && second.is_open());
    }

    #[tokio::test]
    async fn a_new_meeting_language_reopens_the_engine_from_any_thread() {
        let (session, socket, _m) = setup();
        session.start().await.unwrap();
        let first = socket.lock().unwrap().clone().unwrap();
        session.deps.settings.update(&json!({ "audioLanguage": "tr" }), Origin::Local);
        let s = session.clone();
        on_a_plain_thread(move || s.sync_engine());
        until("the new engine", || socket.lock().unwrap().as_ref().is_some_and(|now| !Arc::ptr_eq(&first, now) && now.is_open())).await;
    }

    fn spoken(session: &RecordingSession, from: usize) -> Vec<String> {
        session.practised_from(from).into_iter().map(|s| s.text).collect()
    }

    #[tokio::test]
    async fn a_practice_records_the_microphone_and_never_becomes_a_meeting() {
        let discarded = Arc::new(AtomicBool::new(false));
        let d = discarded.clone();
        let (session, socket, meetings) = setup_hooked(None, Some(Arc::new(move || d.store(true, Ordering::SeqCst))));
        let root = std::env::temp_dir().join(format!("meetingly-practice-{}-{}", std::process::id(), crate::chat::new_id()));
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let s = session.clone();
        autosave.set_draft(Arc::new(move || s.draft()));
        let current = || socket.lock().unwrap().clone().unwrap();
        let shown = |s: &RecordingSession| (s.state()["practice"].clone(), s.state()["audioSource"].clone());

        for source in ["both", "system"] {
            session.deps.settings.update(&json!({ "audioSource": source }), Origin::Local);
            session.start_practice().await.unwrap();
            assert_eq!((session.status().as_str(), session.is_practice()), ("recording", true));
            assert_eq!(shown(&session), (json!(true), json!("microphone")), "whatever the setting is");

            said(&current(), "I led the migration", "you", true);
            said(&current(), "and it took a year", "you", true);
            assert!(session.draft().is_none());
            autosave.save();
            assert!(session.finish().await.is_none());
            autosave.save();
            assert!(meetings.list().is_empty() && !root.exists(), "no meeting and no text file");
            assert!(!discarded.load(Ordering::SeqCst));
            assert_eq!((session.status().as_str(), current().is_open()), ("idle", false));

            // The caller still reads what was said, from any point on.
            assert_eq!((session.segment_count(), session.is_practice()), (2, true));
            assert_eq!(spoken(&session, 1), ["and it took a year"]);
            assert!(spoken(&session, 2).is_empty() && spoken(&session, 9).is_empty());
        }

        // The next meeting has nothing of it.
        session.start().await.unwrap();
        assert_eq!((session.is_practice(), session.segment_count(), shown(&session)), (false, 0, (json!(false), json!("system"))));
        said(&current(), "The launch is in May", "them", true);
        assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: The launch is in May");
        assert_eq!(meetings.list().len(), 1);
    }

    #[tokio::test]
    async fn a_practice_and_a_meeting_do_not_mix() {
        let (session, socket, _m) = setup();
        let current = || socket.lock().unwrap().clone().unwrap();
        session.start().await.unwrap();
        said(&current(), "The launch is in May", "them", true);
        assert_eq!(session.start_practice().await.unwrap_err(), "Finish the current meeting first.");
        session.end_practice(); // a practice that is already gone ends late
        assert_eq!((session.status().as_str(), session.is_practice(), session.segment_count()), ("recording", false, 1));
        session.finish().await.unwrap();

        // The shortcut, the toolbar and the page's own pause are for meetings.
        session.start_practice().await.unwrap();
        assert_eq!(session.start_practice().await.unwrap_err(), "Finish the current practice first.");
        session.start().await.unwrap();
        session.pause();
        session.resume();
        assert_eq!((session.status().as_str(), session.is_practice()), ("recording", true));
        session.state.lock().unwrap().status = "paused".into(); // the engine is gone for good
        session.resume();
        assert_eq!(session.status(), "paused");

        // The X in the toolbar.
        said(&current(), "I led the migration", "you", true);
        session.cancel();
        assert_eq!((session.status().as_str(), session.segment_count()), ("idle", 0));
    }

    #[tokio::test]
    async fn of_two_starts_at_once_only_one_goes_on() {
        // The page starts a practice while the "listen" shortcut starts a meeting: here, from within the first start.
        let (session, _socket, _m) = setup();
        let (s, begun) = (Arc::downgrade(&session), Arc::new(Mutex::new(0)));
        let log = begun.clone();
        session.events.on("started", move |_| {
            *log.lock().unwrap() += 1;
            futures_util::future::FutureExt::now_or_never(s.upgrade().unwrap().start());
        });
        session.start_practice().await.unwrap();
        assert_eq!((*begun.lock().unwrap(), session.is_practice()), (1, true), "a practice that lost its flag would be saved as a meeting");
    }

    #[tokio::test]
    async fn words_still_on_their_way_do_not_land_in_the_next_session() {
        let (session, socket, _m) = setup();
        session.start_practice().await.unwrap();
        let practised = socket.lock().unwrap().clone().unwrap();
        let (arrived, has_arrived) = std::sync::mpsc::channel();
        let (go_on, may_go_on) = std::sync::mpsc::channel();
        let may_go_on = Mutex::new(may_go_on);
        session.events.on("transcript", move |_| {
            let _ = arrived.send(());
            let _ = may_go_on.lock().unwrap().recv_timeout(Duration::from_secs(5));
        });
        let speech = std::thread::spawn(move || said(&practised, "My notice period is three months", "you", true));
        has_arrived.recv().unwrap();
        session.end_practice();
        session.start().await.unwrap();
        go_on.send(()).unwrap();
        speech.join().unwrap();
        assert_eq!((session.segment_count(), session.last_to_answer()), (0, None));
        assert!(session.finish().await.is_none(), "nothing was said in the meeting");
    }

    #[tokio::test]
    async fn no_request_can_read_a_practice_during_it_or_after() {
        for private in [false, true] {
            let (session, socket, _m) = setup();
            let heard = Arc::new(Mutex::new(0));
            let h = heard.clone();
            session.events.on("utterance", move |_| *h.lock().unwrap() += 1);
            keep_local(&session, private);
            let nothing = |s: &RecordingSession| {
                SessionView::recent_transcript(s, 15, 4000).is_empty()
                    && TranscriptSource::transcript_text(s).is_empty()
                    && TranscriptSource::recent_transcript(s, 15, 3000).is_empty()
                    && s.last_to_answer().is_none()
                    && SessionView::last_utterance(s).is_none()
            };
            session.start_practice().await.unwrap();
            session.set_hears_other_side(false); // only the microphone: a meeting would answer the user's own words
            said(&socket.lock().unwrap().clone().unwrap(), "My notice period is three months", "you", true);
            assert!(nothing(&session));
            assert_eq!((session.transcript().as_str(), *heard.lock().unwrap()), ("You: My notice period is three months", 1), "the page shows it");
            session.end_practice();
            assert!(nothing(&session));
            assert_eq!(spoken(&session, 0), ["My notice period is three months"]);

            session.start().await.unwrap();
            assert!(nothing(&session));
            said(&socket.lock().unwrap().clone().unwrap(), "The launch is in May", "them", true);
            assert_eq!(SessionView::recent_transcript(&*session, 15, 4000), "Them: The launch is in May");
        }
    }

    #[tokio::test]
    async fn a_practice_turns_private_like_a_meeting() {
        let (session, _socket, _m) = setup();
        session.start_practice().await.unwrap();
        assert!(!session.is_private());
        keep_local(&session, true);
        keep_local(&session, false);
        assert!(session.is_private());
        session.end_practice();
        assert!(session.is_private());
        session.start_practice().await.unwrap();
        assert!(!session.is_private());
    }

    #[tokio::test]
    async fn while_muted_the_engine_gets_silence_of_the_same_length() {
        let (session, socket, _m) = setup();
        for (stereo, bytes) in [(true, 8), (false, 4)] {
            session.start_practice().await.unwrap();
            let engine = socket.lock().unwrap().clone().unwrap();
            engine.stereo.store(stereo, Ordering::SeqCst);
            let heard = |muted: bool| {
                session.set_muted(muted);
                engine.audio.lock().unwrap().clear();
                session.send_audio(&[1; 8]);
                engine.audio.lock().unwrap().clone()
            };
            assert_eq!(heard(true), vec![0; bytes], "silence, not nothing: the engine must hear the sentence end");
            assert_eq!(heard(false), vec![1; bytes]);
            heard(true);
            session.end_practice();

            session.start().await.unwrap();
            let engine = socket.lock().unwrap().clone().unwrap();
            session.send_audio(&[1; 8]);
            assert_eq!(*engine.audio.lock().unwrap(), vec![1; 8], "a new session starts unmuted");
            session.set_muted(true); // a practice that is already gone mutes late
            session.send_audio(&[1; 8]);
            assert_eq!(*engine.audio.lock().unwrap(), vec![1; 16], "a meeting is never silenced");
            session.cancel();
        }
    }

    #[tokio::test]
    async fn a_session_that_ended_while_its_engine_opened_stays_ended() {
        for (practice, result) in [(true, Ok(())), (true, Err("stopped".to_string())), (false, Ok(())), (false, Err("stopped".to_string()))] {
            let (session, engines, meetings) = SlowEngines::setup();
            let start = engines.connecting(&session, practice).await;
            if practice { session.end_practice() } else { drop(session.cancel()) }
            let states = Arc::new(Mutex::new(vec![]));
            let log = states.clone();
            session.events.on("state", move |s| log.lock().unwrap().push(s.clone()));

            engines.report(0, result.clone()).await;
            assert_eq!(session.status(), "idle", "{practice} {result:?}");
            assert!(session.state()["notice"].is_null(), "ending it was no failure");
            assert!(states.lock().unwrap().is_empty(), "the page would open the microphone: {states:?}");
            // For a meeting nobody waits for an answer other than the state.
            let answer = start.await.unwrap();
            assert_eq!(answer, if practice { Err("Cancelled.".to_string()) } else { Ok(()) });
            assert!(meetings.list().is_empty());
            assert_eq!(engines.open(), 0, "an engine that is ready too late is closed");
        }
    }

    #[tokio::test]
    async fn an_engine_of_the_session_before_leaves_the_next_one_alone() {
        for (practice, late, result) in [(true, false, Err("stopped".to_string())), (true, true, Ok(())), (false, false, Ok(())), (false, true, Err("stopped".to_string()))] {
            let (session, engines, meetings) = SlowEngines::setup();
            let first = engines.connecting(&session, practice).await;
            session.cancel(); // the X in the toolbar
            let second = engines.connecting(&session, false).await;
            if late {
                // The first engine reports while the meeting still waits for its own.
                engines.report(0, result.clone()).await;
                assert_eq!(session.status(), "connecting", "{practice} {result:?}");
            }
            engines.report(1, Ok(())).await;
            assert_eq!(second.await.unwrap(), Ok(()));
            said(&engines.get(1), "The launch is in May", "them", true);
            if !late {
                engines.report(0, result.clone()).await;
            }
            assert_eq!(first.await.unwrap().is_err(), practice);
            assert_eq!((session.status().as_str(), session.state()["connected"].clone()), ("recording", json!(true)), "{practice} {result:?}");
            assert_eq!(session.finish().await.expect("the meeting").full_transcript_text, "Them: The launch is in May");
            assert_eq!((meetings.list().len(), engines.open()), (1, 0));
        }
    }

    #[tokio::test]
    async fn a_resume_that_waits_for_its_engine_follows_the_same_rule() {
        for result in [Ok(()), Err("stopped".to_string())] {
            let (session, engines, _m) = SlowEngines::setup();
            let resuming = || async {
                let n = engines.count();
                let start = engines.connecting(&session, false).await;
                engines.report(n, Ok(())).await;
                start.await.unwrap().unwrap();
                session.pause();
                engines.get(n).close();
                session.resume();
                until("the next engine", || engines.count() == n + 2).await;
                assert_eq!(session.status(), "connecting");
                session.cancel();
                n + 1
            };
            // Ended, and nothing after it.
            let engine = resuming().await;
            engines.report(engine, result.clone()).await;
            assert_eq!(session.status(), "idle", "{result:?}");
            assert!(session.state()["notice"].is_null());

            // Ended, and a meeting after it.
            let engine = resuming().await;
            let next = engines.connecting(&session, false).await;
            engines.report(engine + 1, Ok(())).await;
            next.await.unwrap().unwrap();
            said(&engines.get(engine + 1), "The launch is in May", "them", true);
            engines.report(engine, result.clone()).await;
            assert_eq!(session.status(), "recording", "{result:?}");
            assert!(session.finish().await.is_some());
            assert_eq!(engines.open(), 0);
        }
    }

    #[tokio::test]
    async fn a_failed_resume_keeps_the_meeting_and_can_be_tried_again() {
        let offline = "Cannot reach the Meetingly server. Check your internet connection.";
        for finish_at_once in [false, true] {
            let (session, engines, meetings) = SlowEngines::setup();
            engines.recording(&session).await;
            said(&engines.get(0), "The launch is in May.", "them", true);
            said(&engines.get(0), "We need a price.", "you", true);
            let started = session.state()["startedAt"].clone();
            // The last of the five reconnects has failed.
            session.state.lock().unwrap().reconnects = MAX_RECONNECTS;
            engines.lose();
            assert_eq!((session.status().as_str(), session.state()["notice"].as_str()), ("paused", Some("Connection lost. Press resume to reconnect.")));

            let states = Arc::new(Mutex::new(vec![]));
            let log = states.clone();
            session.events.on("state", move |s| log.lock().unwrap().push(s["status"].as_str().unwrap().to_string()));
            session.resume();
            until("the engine", || engines.count() == 2).await;
            engines.report(1, Err(offline.into())).await;
            assert_eq!(session.state()["notice"], offline);
            assert_eq!(*states.lock().unwrap(), ["connecting", "paused"], "at no moment over: chat and the page would let go of it");
            assert_eq!(session.state()["startedAt"], started);
            assert_eq!(session.draft().unwrap().transcript.len(), 2);

            let mut text = "Them: The launch is in May.\nYou: We need a price.".to_string();
            if !finish_at_once {
                session.resume();
                until("the next engine", || engines.count() == 3).await;
                engines.report(2, Ok(())).await;
                assert_eq!((session.status().as_str(), session.state()["notice"].clone()), ("recording", Value::Null));
                said(&engines.get(2), "Agreed.", "them", true);
                text += "\nThem: Agreed.";
            }
            assert_eq!(session.finish().await.expect("the meeting").full_transcript_text, text);
            assert_eq!((meetings.list().len(), engines.open()), (1, 0));
        }
    }

    #[tokio::test]
    async fn finish_while_a_resume_waits_for_its_engine_keeps_the_meeting() {
        for result in [Ok(()), Err("stopped".to_string())] {
            let (session, engines, meetings) = SlowEngines::setup();
            engines.recording(&session).await;
            said(&engines.get(0), "The launch is in May.", "them", true);
            session.pause();
            engines.get(0).close();
            session.resume();
            until("the engine", || engines.count() == 2).await;
            assert_eq!(session.finish().await.expect("the meeting").full_transcript_text, "Them: The launch is in May.");
            engines.report(1, result.clone()).await;
            assert_eq!((session.status().as_str(), meetings.list().len(), engines.open()), ("idle", 1, 0), "{result:?}");
        }
    }

    #[tokio::test]
    async fn a_first_start_that_fails_is_over_with_the_reason() {
        let (session, engines, _m) = SlowEngines::setup();
        let start = engines.connecting(&session, false).await;
        engines.report(0, Err("The speech model took too long to start.".into())).await;
        assert_eq!(start.await.unwrap().unwrap_err(), "The speech model took too long to start.");
        assert_eq!((session.status().as_str(), session.state()["notice"].as_str()), ("idle", Some("The speech model took too long to start.")));
        assert_eq!((session.state()["startedAt"].clone(), engines.open()), (Value::Null, 0));
    }

    #[tokio::test]
    async fn an_engine_that_was_replaced_does_not_touch_the_one_after_it() {
        // Resume opens an engine while a reconnect still waits its second: the reconnect has nothing left to do.
        let (session, engines, _m) = SlowEngines::setup();
        engines.recording(&session).await;
        said(&engines.get(0), "The launch is in May.", "them", true);
        engines.lose();
        session.pause();
        session.resume();
        until("the engine", || engines.count() == 2).await;
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(engines.count(), 2, "one engine at a time");

        // This one is lost while it opens, and a reconnect replaces it before it reports.
        for late in [Err("stopped".to_string()), Ok(())] {
            let replaced = engines.count() - 1;
            assert_eq!(session.status(), "connecting");
            session.state.lock().unwrap().reconnects = 0; // the first reconnect waits one second, later ones longer
            engines.lose();
            until("the reconnect", || engines.count() == replaced + 2).await;
            engines.report(replaced, late.clone()).await;
            assert_eq!(session.status(), "connecting", "{late:?} was not about the engine it waits for");
        }
        engines.report(engines.count() - 1, Ok(())).await;
        assert_eq!((session.status().as_str(), session.state()["connected"].clone(), engines.open()), ("recording", json!(true), 1));

        said(&engines.get(engines.count() - 1), "Agreed.", "them", true);
        assert_eq!(session.finish().await.unwrap().full_transcript_text, "Them: The launch is in May. Agreed.");
        assert_eq!(engines.open(), 0);
    }

    #[tokio::test]
    async fn a_reconnect_of_the_session_before_leaves_the_next_one_alone() {
        let lost = |engine: &FakeSocket| (engine.sink)(SocketEvent::Close { code: 1006, reason: "gone".into(), by_us: false });
        // The engine is lost, the session is ended and a meeting starts: all before the first reconnect, a second later.
        let (session, engines, _m) = SlowEngines::setup();
        let first = engines.connecting(&session, false).await;
        engines.report(0, Ok(())).await;
        first.await.unwrap().unwrap();
        lost(&engines.get(0));
        session.cancel();
        let next = engines.connecting(&session, false).await;
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(engines.count(), 2, "the meeting keeps the engine it waits for");
        engines.report(1, Ok(())).await;
        next.await.unwrap().unwrap();
        assert_eq!(session.status(), "recording");

        // This time the reconnect already waits for its engine.
        lost(&engines.get(1));
        until("the reconnect", || engines.count() == 3).await;
        session.cancel();
        let next = engines.connecting(&session, false).await;
        engines.report(3, Ok(())).await;
        next.await.unwrap().unwrap();
        engines.report(2, Err("stopped".into())).await;
        assert!(session.state()["notice"].is_null(), "{}", session.state());
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!((engines.count(), session.status().as_str()), (4, "recording"));

        // Its own reconnects still work.
        lost(&engines.get(3));
        until("the reconnect", || engines.count() == 5).await;
        engines.report(4, Ok(())).await;
        assert_eq!((session.status().as_str(), session.state()["connected"].clone(), session.state()["notice"].clone()), ("recording", json!(true), Value::Null));
        session.cancel();
        assert_eq!(engines.open(), 0);
    }

    /// How long `settle` took, and how often it asked the engine for what it still held.
    async fn settled(session: &RecordingSession, engine: &FakeSocket, quiet: u64, max: u64) -> (u128, usize) {
        let flushes = Arc::new(Mutex::new(0));
        let f = flushes.clone();
        *engine.at_the_end.lock().unwrap() = Some(Arc::new(move || *f.lock().unwrap() += 1));
        let began = Instant::now();
        session.settle(Duration::from_millis(quiet), Duration::from_millis(max)).await;
        let took = began.elapsed().as_millis();
        *engine.at_the_end.lock().unwrap() = None;
        let flushes = *flushes.lock().unwrap();
        (took, flushes)
    }

    fn live(engine: &FakeSocket, text: &str) {
        live_from(engine, text, "you");
    }

    /// The sentence that this side is in the middle of.
    pub(crate) fn live_from(engine: &FakeSocket, text: &str, channel: &str) {
        {
            let mut live = engine.live.lock().unwrap();
            match live.iter().position(|(side, _)| side == channel) {
                Some(at) if text.is_empty() => drop(live.remove(at)),
                Some(at) => live[at].1 = text.into(),
                None if text.is_empty() => {}
                None => live.push((channel.into(), text.into())),
            }
        }
        (engine.sink)(SocketEvent::Transcript(TranscriptEvent { text: text.into(), is_final: false, speech_final: false, confidence: 1.0, channel: Some(channel.into()), ..Default::default() }));
    }

    #[tokio::test]
    async fn settle_waits_for_quiet_and_for_the_open_sentence_but_not_forever() {
        let (session, socket, _m) = setup();
        session.start_practice().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();

        // Nothing was said: the quiet counts from the call.
        let (took, flushes) = settled(&session, &engine, 200, 5000).await;
        assert!((200..1500).contains(&took) && flushes == 1, "{took} ms, {flushes}");
        // Words from before the call do not shorten it.
        said(&engine, "I led", "you", true);
        tokio::time::sleep(Duration::from_millis(250)).await;
        let (took, _) = settled(&session, &engine, 200, 5000).await;
        assert!((200..1500).contains(&took), "{took} ms");

        // A sentence is still open, and ends on the speech thread while settle waits.
        live(&engine, "and then we");
        let late = engine.clone();
        let speech = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            said(&late, "and then we moved", "you", true);
        });
        let (took, flushes) = settled(&session, &engine, 200, 5000).await;
        assert!((600..2500).contains(&took) && flushes == 1, "{took} ms, {flushes}");
        assert_eq!(spoken(&session, 1), ["and then we moved"]);
        speech.join().unwrap();

        // It never ends: the limit does, and the engine is still asked.
        live(&engine, "erm");
        let (took, flushes) = settled(&session, &engine, 100, 500).await;
        assert!((500..1800).contains(&took) && flushes == 1, "{took} ms, {flushes}");
        // Live words that went away without a sentence are not open.
        live(&engine, "");
        let (took, _) = settled(&session, &engine, 100, 5000).await;
        assert!(took < 1500, "{took} ms");

        // Somebody speaks, and the engine has no words for it yet.
        engine.speech.store(true, Ordering::SeqCst);
        let late = engine.clone();
        let speech = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            said(&late, "It was hard.", "you", true);
            late.speech.store(false, Ordering::SeqCst);
        });
        let (took, _) = settled(&session, &engine, 200, 5000).await;
        assert!((600..2500).contains(&took), "{took} ms");
        speech.join().unwrap();

        // The X while it waits.
        live(&engine, "and");
        let s = session.clone();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            s.cancel();
        });
        let (took, _) = settled(&session, &engine, 100, 5000).await;
        assert!(took < 1500, "{took} ms");
        stop.join().unwrap();
        // The next session does not wait for the last one's open words.
        session.start_practice().await.unwrap();
        let engine = socket.lock().unwrap().clone().unwrap();
        let (took, _) = settled(&session, &engine, 100, 5000).await;
        assert!(took < 1500, "{took} ms");
    }

    #[test]
    fn downmix_takes_the_average() {
        assert_eq!(downmix(&[0x10, 0x00, 0x30, 0x00]), vec![0x20, 0x00]);
    }
}
