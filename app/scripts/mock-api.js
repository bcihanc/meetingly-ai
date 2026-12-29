// A fake window.api for the browser preview (vite.mock.config.mts). Drive it from the console:
//   window.mock.set("chat:history", [...])   what a channel answers: a value, or a function of the arguments
//   window.mock.emit("session:state", {...}) call the listeners the interface registered
//   window.mock.calls                        every invoke so far, as [channel, ...args]
import { DEFAULT_SETTINGS, DEFAULT_SHORTCUTS } from "../shared/types"
import { version } from "../package.json"

const listeners = {}
const calls = []
const emit = (channel, payload) => {
  if (channel === "practice:state") sessionStorage.setItem("practice", JSON.stringify(payload))
  if (channel === "ask:changed") ask = payload
  listeners[channel]?.forEach((listener) => listener(payload))
}

let settings = {
  ...DEFAULT_SETTINGS,
  shortcuts: DEFAULT_SHORTCUTS.mac,
  ownKey: { baseUrl: "http://localhost:11434/v1", model: "demo", hasKey: false },
  version,
  platform: "darwin",
  uiLocale: "en",
  shortcutConflicts: []
}

// 200 stored meetings, newest first: meeting 0 has a full report, 1 is private, 2 is old (no speakers),
// 3 is long, 4 has a report being made and 5 a failed one; after that the statuses repeat.
// All have a sound, 1 also a picture, 8 one that is not put together, but not 2 (no places in its lines either) and 7 (its recording is deleted). The sound
// of 5 ended before the meeting did. The text file of 6 was edited, that of 2 is not found, and that of 8 cannot be read.
// Meeting 0 has two people on the other side, Ayşe, which is a guess that its report has too, and one without a name. 1 has
// one person, 3 has three, 7 two whom nobody can hear any more, 10 ten, and in 13 all three have a certain name. In all others
// nobody was told apart. window.mock.failReport = true makes the next report fail, and window.mock.cut = true cuts off every
// new report, mail and answer. The report of 0 knows where its points were said, and so does every one that is made here. Those of the others are from before that. window.mock.find("m0") tells them apart once more, in 5 s.
// The voices of Ayşe, Mehmet and Elif are saved. That is how the guess in 0 was made, and in 3 the second person can be Mehmet
// or Elif. Meetingly cannot remember a voice of 1, which is too short, nor of one without a recording. The second person in 0
// sounds like Mehmet: remembered under another name, the answer is the question whether it is him. With the name of Ayşe or
// Elif it says too that he cannot get that name (`nameTaken`). Nobody else sounds like anybody, so with a name that is saved
// the answer is that it is saved with another voice. A "No" counts while the app still listens, for 1.5 seconds.
// window.mock.lockVoices() is the Mac on which the saved voices cannot be opened, until all of them are forgotten.
const SECONDS_A_LINE = 4
const TITLES = ["Weekly sync", "Acme pricing call", "Design review", "Interview with a candidate for the platform team", "Planning"]
const SAID = ["Shall we start with the pricing?", "I can send the offer on Friday.", "The release moves to next week.", "Who takes the follow-up?"]
const REPORT = {
  title: "Weekly sync",
  overview: "The team went through the pricing offer and moved the release by a week.",
  keyPoints: ["The offer covers two years", "Testing needs three more days"],
  decisions: ["Release on the 8th", "Send the offer on Friday"],
  actionItems: ["Ann: write the offer", "Ben: update the release notes"],
  nextSteps: ["Meet again on Monday"],
  followUpQuestions: ["Does the discount apply to renewals?"],
  topics: ["pricing", "release"],
  generatedAt: Date.now(),
  language: "en"
}
// With one place, three, an unsure one and none.
const reportOf = (m) => {
  const from = (...lines) => ({ places: lines.map((n) => placeOf(m.lines[n])), unsure: false })
  return {
    ...REPORT,
    generatedAt: Date.now(),
    actionItems: ["You: write the offer", "You and Ayşe: update the release notes", "Speaker 2: book a room", "Look for a second date"],
    owners: ["You", "You, Ayşe", "Speaker 2", null],
    evidence: {
      keyPoints: [from(0), null],
      decisions: [{ ...from(2), unsure: true }, from(1, 5, 7)],
      actionItems: [from(1), null, { ...from(3, 6), unsure: true }, from(4)],
      nextSteps: [null],
      followUpQuestions: [from(0)],
      topics: [null, from(2)]
    }
  }
}
const placeOf = ({ n, seg, from, label }) => ({ n, seg, from, you: label === "You" })
const stored = (id) => meetings.find((m) => m.id === id)
const meetings = Array.from({ length: 200 }, (_, i) => {
  const status = i === 4 ? "processing" : i === 5 ? "failed" : i > 5 && i % 9 === 0 ? "failed" : "completed"
  const hasReport = i === 0 || (i > 5 && status === "completed" && i % 3 !== 0)
  const startTime = Date.now() - i * 7 * 3_600_000
  const lines = Array.from({ length: { 3: 150, 10: 40 }[i] ?? 8 }, (_, n) => ({
    n,
    label: i === 2 ? "" : ["Them", "You", "Speaker 2", "Unknown"][i === 3 ? n % 4 : n % 2],
    text: i === 3 ? `${n}. ${SAID.join(" ")}`.repeat(1 + (n % 3)) : SAID[n % SAID.length],
    at: startTime + n * 20_000,
    // The imported one has only a text.
    ...(i === 2
      ? { seg: null, lastSeg: null, from: null, parts: [] }
      : { seg: n, lastSeg: n, from: n * SECONDS_A_LINE * 1000, parts: [{ seg: n, from: n * SECONDS_A_LINE * 1000, to: n * SECONDS_A_LINE * 1000 + 3500 }] })
  }))
  return {
    id: `m${i}`,
    title: i === 2 ? "Imported meeting from the old app" : TITLES[i % TITLES.length],
    startTime,
    duration: i === 1 ? 45_000 : (3 + (i % 57)) * 60_000,
    status,
    hasReport,
    localOnly: i === 1,
    kind: null,
    unfinished: i === 6,
    recording: i === 2 || i === 7 ? null : { sound: true, video: i === 1, parts: i === 8, notice: i === 8 ? "The picture could not be put together. Meetingly tries again at its next start." : null, bytes: i === 1 || i === 8 ? 1_240_000_000 : 21_600_000 },
    summary: hasReport ? REPORT : null,
    reportError: i === 5 ? "localhost:11434 is not answering. Is the server running?" : null,
    people: [],
    findingPeople: false,
    openNames: [],
    reportOutdated: false,
    reminded: [],
    lines: lines.map((line) => ({ ...line, isName: false, speaker: null }))
  }
})
// The people of these meetings: a guess has a question mark, and nobody has named the empty ones.
const PEOPLE = {
  0: ["Ayşe?", ""],
  1: [""],
  3: ["", "", ""],
  7: ["Zeynep Kılıç", ""],
  10: ["Ayşe?", "Burak Demir", "", "", "Deniz?", "", "Gökhan Öztürk", "", "", ""],
  13: ["Zeynep Kılıç", "Burak Demir", "İrem Çağlayan"]
}
// Who says each segment of the other side. The labels and the clips follow from that, as in the app.
const spoken = Object.fromEntries(
  Object.entries(PEOPLE).map(([i, names]) => {
    const m = meetings[i]
    m.people = names.map((name, speaker) => ({ speaker, name: name.replace("?", "") || null, confirmed: Boolean(name) && !name.endsWith("?"), remembered: false, saved: null, offered: [], clips: [] }))
    // The names that its report was written with. One from before them has none.
    m.reported = i === "0" || i === "13" ? m.people.filter((p) => p.name).map((p) => p.name) : []
    let next = 0
    // Every seventh one has two people in it, so it is nobody's.
    return [m.id, m.lines.map((line) => (line.label === "You" ? undefined : ++next % 7 ? next % names.length : null))]
  })
)
Object.assign(meetings[0].people[0], { remembered: true, saved: "v1" })
meetings[3].people[1].offered = ["Mehmet", "Elif Şahin-Karaosmanoğlu"]
const relabel = (m) => {
  const who = spoken[m.id]
  m.people = m.people.filter((p) => who.includes(p.speaker))
  m.lines.forEach((line) => {
    if (who[line.seg] === undefined) return
    const person = m.people.find((p) => p.speaker === who[line.seg])
    const alone = m.people.length < 2
    line.isName = Boolean(person?.name)
    line.label = person?.name ? person.name + (person.confirmed ? "" : "?") : person && !alone ? `Speaker ${person.speaker + 1}` : "Them"
    line.speaker = line.label === "Them" ? null : person.speaker
  })
  for (const p of m.people) {
    p.clips = m.lines.filter((line) => who[line.seg] === p.speaker).slice(0, 2).map(({ from }) => ({ from, to: from + 3500 }))
  }
  const names = new Map((m.summary ? (m.reported ?? []) : []).map((name) => [name.toLowerCase(), name]))
  m.openNames = [...names].filter(([lower]) => !m.people.some((p) => p.confirmed && p.name.toLowerCase() === lower)).map(([, name]) => name)
}
Object.keys(spoken).forEach((id) => relabel(stored(id)))
stored("m0").summary = reportOf(stored("m0"))
// Changes the people of a meeting as the user has asked for it, and tells the page.
const mend = (id, change, saysSomethingElse = true) => {
  const m = stored(id)
  if (m.findingPeople) throw new Error("Meetingly is still finding out who spoke. Try again when that is done.")
  change(m, (speaker) => {
    const person = m.people.find((p) => p.speaker === speaker)
    if (!person) throw new Error("This person is no longer in the meeting.")
    return person
  })
  relabel(m)
  settle()
  m.reportOutdated ||= Boolean(m.summary) && saysSomethingElse
  emit("meetings:changed")
}
// `from` are the meetings that a voice is from. Those of the first three are not in the list.
let voices = [
  { id: "v1", name: "Ayşe", from: ["x1", "x2", "x3"], since: Date.now() - 60 * 86_400_000 },
  { id: "v2", name: "Mehmet", from: ["x1"], since: Date.now() - 9 * 86_400_000 },
  { id: "v3", name: "Elif Şahin-Karaosmanoğlu", from: Array.from({ length: 10 }, (_, n) => `x${n}`), since: Date.now() - 200 * 86_400_000 }
]
// Whose voice the people of a meeting really have.
const soundsLike = { m0: ["v1", "v2"], m3: [null, "v2"] }
const LOCKED = "The saved voices cannot be opened on this computer. If it stays that way, forget all of them in Settings and save them again."
const plainName = (name) => name.toLowerCase().normalize("NFD").replace(/\p{M}/gu, "").replaceAll("ı", "i")
const isSame = (a, b) => Boolean(a && b) && plainName(a) === plainName(b)
const savedAs = (name) => voices.find((v) => isSame(v.name, name))
// `saved` is the link of a person to a voice, as in the app. The page sees `remembered`.
const link = (p, saved) => Object.assign(p, { saved, remembered: Boolean(saved) })
// The rules of `settle` in people/remember.rs: a print belongs to somebody in its meeting who is certainly that person, and a
// guess has the name that the voice has.
const settle = () => {
  if (window.mock.locked) return
  const told = (id) => meetings.find((m) => m.id === id && m.people.length)
  for (const v of voices) v.from = v.from.filter((id) => !told(id) || told(id).people.some((p) => p.confirmed && p.saved === v.id))
  voices = voices.filter((v) => v.from.length)
  for (const m of meetings.filter((m) => m.people.length)) {
    for (const p of m.people) {
      const voice = voices.find((v) => v.id === p.saved)
      if (!voice) link(p, null)
      else if (!p.confirmed) p.name = voice.name
      p.offered = p.offered.filter(savedAs)
    }
    relabel(m)
  }
}
const hear = (voice, meeting) => (voice.from = [...voice.from.filter((id) => id !== meeting), meeting].slice(-10))
// What a meeting has given can be of anybody in it who is certainly that person, so none of them is linked any longer.
const unlink = (m, p) => {
  const { saved } = p
  if (p.confirmed) m.people.filter((other) => other.confirmed && other.saved === saved).forEach((other) => link(other, null))
  link(p, null)
}
// The rules of `follow` in saved_people.rs: what becomes of the voice when the user changes the name.
const follow = (m, p, name) => {
  const voice = voices.find((v) => v.id === p.saved) ?? (p.offered.some((offered) => isSame(offered, name)) ? savedAs(name) : undefined)
  if (!voice) return link(p, null)
  const alone = p.confirmed && voice.from.every((id) => id === m.id) && !m.people.some((other) => other !== p && other.confirmed && other.saved === voice.id)
  if (name && (isSame(voice.name, name) || (!isSame(p.name, name) && alone && !savedAs(name)))) voice.name = name
  else if (!isSame(p.name, name)) return unlink(m, p)
  link(p, voice.id)
  hear(voice, m.id)
}
// Takes 1.5 seconds, as long as it takes to listen to the recording again. False when the user has said no meanwhile.
let wishes = []
const listen = async (id, p) => {
  if (!p?.confirmed) throw new Error("Enter the name first, or say that it is right.")
  if (!stored(id).recording?.sound) throw new Error("The recording of this meeting is not there, and without it a voice cannot be remembered.")
  if (id === "m1") throw new Error("There is too little of this voice alone in the recording. At least 10 seconds are needed.")
  const wish = { p }
  wishes.push(wish)
  await new Promise((resolve) => setTimeout(resolve, 1500))
  return wishes.includes(wish)
}
// Two people of whom the user has said that they have the same name are one.
const joinNames = (m) => {
  const same = (a, b) => a.confirmed && b.confirmed && a.name.toLowerCase() === b.name.toLowerCase()
  for (const p of [...m.people]) {
    const first = m.people.find((other) => same(other, p))
    if (!first || first === p) continue
    spoken[m.id] = spoken[m.id].map((speaker) => (speaker === p.speaker ? first.speaker : speaker))
    m.people = m.people.filter((other) => other !== p)
  }
}
// Practices: p1 has its feedback, p2 lost it to an error, p3 is private and has none yet.
const FEEDBACK = {
  worked: ["You answered directly and kept it short."],
  improve: ["Back your point with one example.", "Say what you want at the end."],
  answers: [
    { question: "Why do you want to lead this team?", said: "I have been here three years and I know the work.", better: "I have shipped our last two releases from start to end, and I want to help the others do the same." },
    { question: "What would you change first?", said: "", better: "I would start with the review queue, because it holds every release up." },
    { question: "What salary do you expect?", said: "Something fair.", better: "" }
  ],
  shortened: true
}
for (const [i, more] of [
  { feedback: FEEDBACK, hasReport: true },
  { status: "failed", reportError: "localhost:11434 is not answering. Is the server running?" },
  { status: "failed", localOnly: true }
].entries()) {
  meetings.splice(i, 0, {
    id: `p${i + 1}`, title: "Practice: a talk about a team lead role", startTime: Date.now() - (i + 1) * 60_000, duration: 4 * 60_000,
    status: "completed", hasReport: false, localOnly: false, kind: "practice", summary: null, feedback: null, reportError: null, recording: null,
    people: [], findingPeople: false, openNames: [], reportOutdated: false, reminded: [],
    lines: FEEDBACK.answers.flatMap((a, n) => [{ label: "Them", text: a.question }, { label: "You", text: a.said || "…" }].map((line, i) => ({ n: 2 * n + i, seg: 2 * n + i, lastSeg: 2 * n + i, at: 0, from: null, parts: [{ seg: 2 * n + i, from: null, to: null }], isName: false, speaker: null, ...line }))),
    ...more
  })
}
const item = ({ summary, feedback, reportError, lines, recording, people, findingPeople, openNames, reported, reportOutdated, reminded, event, guests, ownTitle, ...rest }) => rest
// The app's address of a recording does not exist in a browser, so a made-up tone takes its place: another height for every
// line. It is always muted. window.mock.failSound = true makes the next one fail, and window.mock.film is the address of a film
// for the meeting that has a picture ("data:video/mp4;base64,AAAA" is one that cannot be played).
const tones = {}
const toneOf = (address) => {
  const id = new URL(address.replace("recording:", "http:")).pathname.split("/")[1]
  if (window.mock.failSound) return "data:audio/wav;base64,AAAA"
  if (window.mock.film && address.includes("/video?")) return window.mock.film
  return (tones[id] ??= (() => {
    const rate = 8000
    const lines = stored(id).lines.length - (id === "m5" ? 3 : 0)
    const samples = Uint8Array.from({ length: lines * SECONDS_A_LINE * rate }, (_, i) => 128 + 40 * Math.sin((i / rate) * 2 * Math.PI * (300 + 40 * (Math.floor(i / rate / SECONDS_A_LINE) % 8))))
    const header = new DataView(new ArrayBuffer(44))
    const text = (at, word) => [...word].forEach((c, i) => header.setUint8(at + i, c.charCodeAt(0)))
    text(0, "RIFF")
    header.setUint32(4, 36 + samples.length, true)
    text(8, "WAVEfmt ")
    header.setUint32(16, 16, true)
    header.setUint32(20, 0x10001, true) // PCM, one side
    header.setUint32(24, rate, true)
    header.setUint32(28, rate, true)
    header.setUint32(32, 0x80001, true) // a byte for every sample
    text(36, "data")
    header.setUint32(40, samples.length, true)
    return URL.createObjectURL(new Blob([header, samples], { type: "audio/wav" }))
  })())
}
HTMLMediaElement.prototype.setAttribute = function (name, value) {
  this.muted = true
  Element.prototype.setAttribute.call(this, name, name === "src" && value.startsWith("recording:") ? toneOf(value) : value)
}
// A question with "slow" in it takes 8 seconds, one with "fail" is rejected. The sources' numbers have a gap.
const source = (n, id, line) => ({ n, meetingId: id, title: stored(id).title, startTime: stored(id).startTime, place: placeOf(stored(id).lines[line]) })
const answerFor = ({ meetingId, includePrivate }) => ({
  text: [
    meetingId ? "**The offer goes out on Friday** [1]." : "**The offer goes out on Friday** [1], and the release moved [3].",
    "",
    "- Ann writes the offer [1]",
    "- Testing needs three more days [3]",
    "- `offers[1]` stays as it is",
    "",
    ...Array.from({ length: 6 }, (_, i) => `Point ${i + 1}: the team talked through the pricing, the discount for renewals and who takes the follow-up.\n`)
  ].join("\n"),
  sources: meetingId ? [source(1, meetingId, 2), source(3, meetingId, 6)] : [source(1, "m0", 1), source(3, "m3", 90)],
  leftOut: meetingId || includePrivate ? 0 : 1,
  cut: window.mock.cut === true
})
// A PDF with "scan" in its name has no text, one with "slow" takes 3 seconds; text files read as they are.
let documents = []
const changeDocuments = (next) => (documents = next).map((d) => ({ ...d }))
const extract = (name, base64) =>
  new Promise((resolve, reject) => {
    const text = /\.(txt|md)$/i.test(name)
      ? new TextDecoder().decode(Uint8Array.from(atob(base64), (c) => c.charCodeAt(0)))
      : "Ada Lovelace\n\nFive years of Rust at Analytical Engines.\n".repeat(20)
    setTimeout(
      () => (name.includes("scan") ? reject(new Error("This PDF has no text in it. It is probably a scan.")) : resolve({ text })),
      name.includes("slow") ? 3000 : 400
    )
  })
// The calendar is not asked for yet. Connect takes 1.5 seconds, as if the user had said yes. For the other states:
// window.mock.set("calendar:state", { access: "refused", calendars: [] }), or "restricted", or connected with null for a
// calendar that does not answer, or not-asked with `lost: true` for one that was connected before an update. Then
// window.dispatchEvent(new Event("focus")).
let calendar = { access: "not-asked", calendars: [], lost: false }
const CALENDARS = [
  { id: "c1", title: "Work", account: "Microsoft 365", color: "#1badf8", leftOut: false },
  { id: "c2", title: "Home", account: "iCloud", color: "#63da38", leftOut: false },
  { id: "c3", title: "Birthdays and anniversaries of everybody in the family", account: "iCloud", color: "#cc73e1", leftOut: true },
  { id: "c4", title: "Team", account: "Google", color: null, leftOut: false }
]
// The events of these meetings, as [title, number of guests or the guests themselves]. The calendar of the mock is connected
// for the meetings, but for the imported 2. window.mock.calendarGone = true is one that is not connected any more: events stay
// and none can be chosen. Around every meeting are three more events, after 1.2 seconds. Around 5 there are none, for 6 the
// calendar does not answer at first, and 7 refuses with an error. 1 has one person and gets a guess when an event with one
// guest is chosen.
const guest = (name, mail, group) => ({ name, ...(mail && { mail }), ...(group && { group }) })
const EVENTS = {
  0: ["Weekly sync with the team", [guest("Ayşe Yılmaz", "ayse.yilmaz@example.com"), guest("Mehmet Demir", "mehmet@example.com"), guest("", "somebody.with.a.long.address@subdomain.example.com"), guest("Sales team", "sales@example.com", true)]],
  3: ["Planning of the first quarter, with the budget of the spring campaign, the move to the new office and everything that was left over from last year", 1],
  5: ["Design review", 0],
  10: ["Release", 40],
  13: ["", 3]
}
const guestsOf = (n) => (Array.isArray(n) ? n : Array.from({ length: n }, (_, i) => guest(`Guest ${i + 1}`, `guest${i + 1}@example.com`)))
const putEvent = (m, event) => {
  m.ownTitle ??= m.title
  m.event = event && { id: event.id, title: event.title, guests: event.guests }
  m.guests = (event?.guests ?? []).filter((g) => g.name && !g.group).map((g) => g.name)
  m.title = event?.title || m.ownTitle
  m.people.filter((p) => p.invited && !p.confirmed).forEach((p) => Object.assign(p, { name: null, invited: false }))
  const [person] = m.people
  if (m.people.length === 1 && !person.name && m.event?.guests.length === 1 && m.guests.length === 1) Object.assign(person, { name: m.guests[0], invited: true })
  if (spoken[m.id]) relabel(m)
}
const eventsAround = (m) => {
  const own = EVENTS[m.id.slice(1)]
  const at = (minutes, length) => ({ start: m.startTime + minutes * 60_000, end: m.startTime + (minutes + length) * 60_000 })
  return [
    { id: "e1", title: "Stand-up", guests: guestsOf(0), ...at(-45, 15) },
    ...(own ? [{ id: "own", title: own[0], guests: guestsOf(own[1]), ...at(-5, 30) }] : []),
    { id: "e2", title: "Interview with a candidate for the platform team, second round", guests: [guest("Deniz Aksoy", "deniz@example.com")], ...at(0, 60) },
    { id: "e3", title: "", guests: guestsOf(12), ...at(40, 30) }
  ]
}
for (const m of meetings.filter(({ id }) => id.slice(1) in EVENTS)) putEvent(m, eventsAround(m).find((event) => event.id === "own"))
let silent = true
// The question of #/ask. The others: window.mock.emit("ask:changed", { id: 2, kind: "over", program: "zoom" }), or
// { id: 3, kind: "event", title: "Weekly sync" }, or null. An answer takes it away, and "never" goes into the settings.
let ask = { id: 1, kind: "call", program: "zoom", title: "Weekly sync" }
const LOCAL = /^(localhost|127\.0\.0\.1|192\.168\..*)$/
let cancelAsk = null
let pending = null
// What is done with a report. A mail takes 1.5 seconds, and each one says how many there were before. For the other answers:
// window.mock.set("after:mail", () => { throw new Error("…") }), and for a mail that is not sure
// to go along whole, window.mock.set("after:open-mail", { whole: true, mayBeCut: true, copied: true, withoutGuests: false }).
// window.mock.set("after:reminders", () => { throw new Error("…") }) for a permission that was refused, and
// window.mock.set("after:pdf", false) for a dialog that was closed.
let mailsWritten = 0
const mailAbout = (m) => ({
  subject: `${m.title}: what we decided`,
  body: `Hello,\n\nthank you for your time (draft ${++mailsWritten}). ${m.summary.overview}\n\nWe have decided:\n${m.summary.decisions.map((d) => `- ${d}`).join("\n")}\n\nBest regards`,
  to: (m.event?.guests ?? []).flatMap((g) => g.mail ?? []),
  report: m.summary.generatedAt,
  cut: window.mock.cut === true
})
const finishReport = (m) => {
  if (window.mock.failReport) {
    window.mock.failReport = false
    Object.assign(m, { status: m.summary ? "completed" : "failed", reportError: "localhost:11434 is not answering. Is the server running?" })
    return emit("meetings:changed")
  }
  // The marks of the reminders follow the same texts.
  const added = m.reminded.map((i) => m.summary.actionItems[i])
  const next = m.kind === "practice" ? null : reportOf(m)
  m.reminded = next ? next.actionItems.flatMap((task, i) => (added.includes(task) ? [i] : [])) : []
  m.reported = m.people.filter((p) => p.name).map((p) => p.name)
  Object.assign(m, { status: "completed", hasReport: true, reportOutdated: false, ...(m.kind === "practice" ? { feedback: FEEDBACK } : { summary: { ...next, cut: window.mock.cut === true } }) })
  if (m.people.length) relabel(m)
  emit("meetings:changed")
}

const setPicture = (screen) => emit("session:state", (answers["session:state"] = { ...answers["session:state"], screen }))
const answers = {
  "meetings:list": () => meetings.map(item),
  "meetings:search": (query) => {
    const word = query.trim().toLowerCase()
    const parts = (text) => {
      const at = text.toLowerCase().indexOf(word)
      const cut = [text.slice(0, at), text.slice(at, at + word.length), text.slice(at + word.length, 160)]
      return cut.map((text, i) => ({ text, mark: i === 1 })).filter((part) => part.text)
    }
    return meetings.flatMap((m) => {
      const line = m.lines.find((l) => l.text.toLowerCase().includes(word))
      const person = m.people.find((p) => p.name?.toLowerCase().includes(word))
      const hit = { id: m.id, place: null, who: person ? parts(person.name + (person.confirmed ? "" : "?")) : [], snippet: [] }
      if (line) return [{ ...hit, place: placeOf(line), snippet: parts(line.text) }]
      if (m.title.toLowerCase().includes(word)) return [{ ...hit, snippet: parts(m.title) }]
      return person ? [hit] : []
    })
  },
  // A copy each time, as over the real bridge.
  "meetings:get": (id) => {
    const m = stored(id)
    return structuredClone(m ? { event: null, guests: [], ...m, canChooseEvent: !window.mock.calendarGone && id !== "m2" && m.kind !== "practice" } : null)
  },
  "meetings:events-near": async (id) => {
    await new Promise((resolve) => setTimeout(resolve, 1200))
    if (id === "m7") throw new Error("macOS does not let Meetingly read your calendar any more. Look at the calendar in Settings.")
    if (id === "m6" && silent) return (silent = false) || null
    return eventsAround(stored(id)).map((event) => ({ ...event, guests: event.guests.length })).filter((event) => id !== "m5" || event.id === "own")
  },
  "meetings:event": async (id, chosen) => {
    await new Promise((resolve) => setTimeout(resolve, 150))
    putEvent(stored(id), eventsAround(stored(id)).find((event) => event.id === chosen) ?? null)
    emit("meetings:changed")
  },
  // An old report stays until the new one is there.
  "meetings:report": (id, again) => {
    const m = stored(id)
    if (m.summary && !again) return
    if (m.localOnly && !settings.privateModel) throw new Error("Set a private model in Settings to make this report.")
    Object.assign(m, { status: "processing", reportError: null })
    emit("meetings:changed")
    setTimeout(() => finishReport(m), 1500)
  },
  "meetings:name": (id, speaker, typed) =>
    mend(id, (m, person) => {
      const name = typed.replace(/[\s:]+/g, " ").trim().slice(0, 60)
      if (/^(you|them|unknown|speaker ?\d+|siz|karşı taraf|konuşmacı ?\d+)$/i.test(name)) throw new Error("The transcript already uses this word for somebody else. Enter a name.")
      const p = person(speaker)
      follow(m, p, name)
      Object.assign(p, { name: name || null, confirmed: Boolean(name), offered: [] })
      joinNames(m)
    }),
  "meetings:confirm": (id, speaker, yes) =>
    mend(id, (m, person) => {
      const p = person(speaker)
      follow(m, p, yes ? p.name : "")
      Object.assign(p, yes ? { confirmed: true } : { name: null, confirmed: false, offered: [] })
      joinNames(m)
    }, !yes),
  "meetings:assign": (id, fromSeg, toSeg, to) =>
    mend(id, (m, person) => {
      const somebody = (speaker) => ({ speaker, name: null, confirmed: false, remembered: false, saved: null, offered: [], clips: [] })
      // Nobody was told apart here, so the other side is one person until now.
      if (to === "new" && !m.people.length) {
        m.people = [somebody(0)]
        spoken[id] = m.lines.map((line) => (line.label === "You" ? undefined : 0))
      }
      const speaker = to === "new" ? Math.max(-1, ...m.people.map((p) => p.speaker)) + 1 : person(to).speaker
      if (to === "new") m.people.push(somebody(speaker))
      spoken[id] = spoken[id].map((who, seg) => (who !== undefined && seg >= fromSeg && seg <= toSeg ? speaker : who))
    }),
  "meetings:remember": async (id, speaker, yes, anyway) => {
    const p = stored(id).people.find((p) => p.speaker === speaker)
    if (!yes) {
      wishes = wishes.filter((wish) => wish.p !== p)
      unlink(stored(id), p)
      settle()
      emit("meetings:changed")
      return null
    }
    if (window.mock.locked) throw new Error(LOCKED)
    if (!(await listen(id, p))) return null
    const like = voices.find((v) => v.id === soundsLike[id]?.[speaker])
    let voice = voices.find((v) => v.id === p.saved)
    if (!voice) {
      voice = savedAs(p.name)
      if (like && like !== voice && !anyway) return { same: { id: like.id, name: like.name, nameTaken: Boolean(voice) } }
      if (voice && voice !== like) throw new Error("This name is saved with another voice. Enter a fuller name, with the surname for example.")
    }
    if (!voice) voices.push((voice = { id: crypto.randomUUID(), name: p.name, from: [], since: Date.now() }))
    hear(voice, id)
    link(p, voice.id)
    settle()
    emit("meetings:changed")
    return null
  },
  "people:rename": async (saved, name, id, speaker) => {
    const voice = voices.find((v) => v.id === saved)
    if (window.mock.locked) throw new Error(LOCKED)
    if (!name.trim()) throw new Error("Enter a name first.")
    if (savedAs(name) && savedAs(name) !== voice) throw new Error("Somebody else is saved under this name.")
    if (!voice) throw new Error("This person has changed in the meantime. Try again.")
    if (id) {
      const p = stored(id).people.find((p) => p.speaker === speaker)
      if (!(await listen(id, p))) return
      hear(voice, id)
      link(p, saved)
    }
    voice.name = name.trim()
    settle()
    emit("meetings:changed")
  },
  "people:list": () => {
    if (window.mock.locked) throw new Error(LOCKED)
    return voices.map(({ from, ...voice }) => ({ ...voice, meetings: from.length }))
  },
  "people:names": () => [...new Set(meetings.flatMap((m) => m.people.filter((p) => p.confirmed).map((p) => p.name)))],
  "people:forget": (id) => {
    wishes = wishes.filter(({ p }) => p.saved !== id && savedAs(p.name)?.id !== id)
    voices = voices.filter((v) => v.id !== id)
    settle()
    emit("meetings:changed")
  },
  "people:forget-all": () => {
    window.mock.locked = false
    emit("app:notices", (answers["app:notices"] = {}))
    wishes = []
    voices = []
    settle()
    emit("meetings:changed")
  },
  "after:pdf": () => new Promise((resolve) => setTimeout(() => resolve(true), 1500)),
  "after:mail": (id) => new Promise((resolve) => setTimeout(() => resolve(mailAbout(stored(id))), 1500)),
  "after:open-mail": { whole: true, mayBeCut: false, copied: false, withoutGuests: false },
  "after:reminders": (id, tasks) => {
    const m = stored(id)
    const added = m.summary.actionItems.flatMap((task, i) => (tasks.includes(task) && !m.reminded.includes(i) ? [i] : []))
    m.reminded = [...m.reminded, ...added]
    emit("meetings:changed")
    return added.length
  },
  "meetings:text-file": async (id) => {
    if (id === "m8") throw new Error("The meeting's text file could not be read. The system refused access.")
    const stays = {
      m2: "Its text file was not found. It may still be in Documents/Meetingly.",
      m6: "Its text file stays, because it is not as Meetingly wrote it: 2026-12-27 14-05 Design review.txt"
    }[id]
    return { goes: !stays && stored(id).kind !== "practice", stays: stays ?? null }
  },
  "meetings:delete": async (id) => {
    const m = stored(id)
    if (!m) throw new Error("This meeting could not be found.")
    if (m.findingPeople) throw new Error("Meetingly is still finding out who spoke. Try again when that is done.")
    if (m.status === "processing") throw new Error("Meetingly is still writing the report or the feedback. Delete it when that is done.")
    const { stays } = await answers["meetings:text-file"](id)
    meetings.splice(meetings.indexOf(m), 1)
    emit("meetings:changed")
    return stays && `It is deleted. ${stays}`
  },
  "meetings:delete-recording": (id, what) => {
    const m = stored(id)
    m.recording = what === "picture" && m.recording?.sound ? { sound: true, video: false, parts: false, notice: null, bytes: 21_600_000 } : null
    emit("meetings:changed")
  },
  "recordings:reveal": null,
  "recordings:size": () => meetings.reduce((sum, m) => sum + (m.recording?.bytes ?? 0), 0),
  "recordings:delete-all": () => {
    meetings.forEach((m) => (m.recording = null))
    emit("meetings:changed")
    return answers["session:state"].status === "idle" ? null : "The recording of the meeting that is going on stays."
  },
  "meetings:show": (id) => {
    pending = id
    emit("panel:tab", "meetings")
    emit("meetings:open", id)
  },
  "meetings:pending": () => {
    const id = pending
    pending = null
    return id
  },
  "meetings:ask": (ask) =>
    new Promise((resolve, reject) => {
      cancelAsk = () => reject(new Error("Cancelled."))
      const fail = ask.question.includes("fail")
      setTimeout(
        () => (fail ? reject(new Error("localhost:11434 is not answering. Is the server running?")) : resolve(answerFor(ask))),
        ask.question.includes("slow") ? 8000 : 600
      )
    }),
  "meetings:ask-cancel": () => cancelAsk?.(),
  "meetings:ask-clear": () => cancelAsk?.(),
  // The state is kept over a reload, as the app keeps it. "fail" in the first field refuses the start, "slow" takes 3 s.
  "practice:state": () => JSON.parse(sessionStorage.getItem("practice") ?? "null") ?? { phase: "idle", n: 0, total: 0, question: "", voice: true, meetingId: null, error: null },
  "practice:start": ({ who, questions }) =>
    new Promise((resolve, reject) => {
      emit("practice:state", { phase: "preparing", n: 1, total: questions, question: "", voice: true, meetingId: null, error: null })
      setTimeout(
        () => (who.includes("fail") ? (emit("practice:state", { phase: "idle", n: 0, total: 0, question: "", voice: true, meetingId: null, error: null }), reject(new Error("Finish the current meeting first."))) : resolve()),
        who.includes("slow") ? 3000 : 300
      )
    }),
  "practice:next": null,
  "practice:finish": null,
  "practice:cancel": null,
  "documents:list": () => changeDocuments(documents),
  "documents:extract": extract,
  "documents:add": (name, text) => changeDocuments([...documents, { id: crypto.randomUUID(), name, chars: [...text.trim()].length, enabled: true }]),
  "documents:toggle": (id, enabled) => changeDocuments(documents.map((d) => (d.id === id ? { ...d, enabled } : d))),
  "documents:remove": (id) => changeDocuments(documents.filter((d) => d.id !== id)),
  "settings:get": () => settings,
  "settings:update": (patch) => {
    settings = { ...settings, ...patch }
    emit("settings:changed", settings)
    return settings
  },
  "shortcuts:pause": null,
  "windows:state": { chat: true, panelTab: "answers" },
  "session:state": { status: "idle", startedAt: null, notice: null, connected: false, audioSource: "both", audioDeviceId: "", screen: "off" },
  // Finds the window after a second: window.mock.set("screen:start", () => emit("app:notices", { screen: "…" })) refuses it.
  "screen:start": () => {
    setPicture("starting")
    setTimeout(() => answers["session:state"].screen === "starting" && setPicture("on"), 1000)
  },
  "screen:stop": () => setPicture("off"),
  "session:last-utterance": null,
  "session:transcript": "",
  "chat:history": [],
  "suggestions:state": { topic: "", items: [], updating: false },
  "ownkey:models": ["demo", "demo-mini"],
  // A plain http address outside this network asks first.
  "ownkey:save": ({ baseUrl, key, model, confirmed }) => {
    const url = baseUrl.trim().replace(/\/+$/, "")
    const { protocol, host, hostname } = new URL(url)
    const local = LOCAL.test(hostname)
    if (!confirmed && protocol === "http:" && !local) return { confirmHost: host, unencrypted: true, settings }
    const hasKey = Boolean(key) || Boolean(settings.ownKey?.hasKey && settings.ownKey.baseUrl === url)
    const destination = model.toLowerCase().endsWith("cloud") && local ? "Ollama's cloud" : host
    return { confirmHost: null, unencrypted: false, settings: answers["settings:update"]({ ownKey: { baseUrl: url, model, hasKey, destination } }) }
  },
  "ownkey:clear": () => answers["settings:update"]({ ownKey: null }),
  "ownkey:pending": false,
  "private:models": ["llama3.1", "qwen3"],
  // An address outside this computer asks first; a model named "broken" fails its check.
  "private:save": ({ baseUrl, key, model, contextTokens, confirmed }) => {
    const url = baseUrl.trim().replace(/\/+$/, "")
    const { protocol, host, hostname } = new URL(url)
    const local = LOCAL.test(hostname)
    const cloud = model.toLowerCase().endsWith("cloud")
    const destination = cloud && local ? "Ollama's cloud" : host
    if (!confirmed && (!local || cloud)) return { confirmHost: destination, unencrypted: !local && protocol === "http:", settings }
    if (model === "broken") throw new Error(`Error invoking remote method 'private:save': Error: ${host} answered 404: check the API address and the model name (broken).`)
    const hasKey = Boolean(key) || Boolean(settings.privateModel?.hasKey && settings.privateModel.baseUrl === url)
    const size = Math.min(Math.max(contextTokens ?? 4096, 2048), 1_000_000)
    const privateModel = { baseUrl: url, model, hasKey, contextTokens: size, destination }
    return { confirmHost: null, unencrypted: false, settings: answers["settings:update"]({ privateModel }) }
  },
  "private:clear": () => answers["settings:update"]({ privateModel: null }),
  "audio:devices": [],
  "audio:start": { warnings: [] },
  "windows:fit": null,
  "app:log": null,
  // An empty list is the interface on any other computer than a Mac with an Apple chip. "people" is there once its model has
  // been downloaded. Before that: window.mock.emit("app:features", ["echo", "recordings", "calendar", "calls", "screen",
  // "pdf", "mail", "reminders"]).
  "app:features": ["echo", "recordings", "people", "calendar", "calls", "screen", "pdf", "mail", "reminders"],
  "calendar:state": () => calendar,
  "calendar:connect": () => new Promise((resolve) => setTimeout(() => resolve((calendar = { access: "connected", calendars: CALENDARS, lost: false })), 1500)),
  "calendar:set": (id, used) => (calendar = { ...calendar, calendars: calendar.calendars.map((c) => (c.id === id ? { ...c, leftOut: !used } : c)) }),
  "ask:state": () => ask,
  "ask:answer": ({ say }) => {
    if (say === "never") answers["settings:update"]({ ignoredPrograms: [...settings.ignoredPrograms, ask.program] })
    emit("ask:changed", null)
  },
  "app:notices": {},
  "app:notice-seen": (cause) => {
    const { [cause]: seen, ...others } = answers["app:notices"]
    emit("app:notices", (answers["app:notices"] = others))
  },
  // Commands with no answer: listed so that only a channel nobody thought of is warned about.
  "app:quit": null,
  "audio:stop": null,
  "chat:answer-last": null,
  "chat:clear": null,
  "chat:screenshot": null,
  "chat:send": null,
  "panel:set-tab": (panelTab) => emit("windows:state", { chat: true, panelTab }),
  "panel:show": (tab) => emit("panel:tab", tab),
  "panel:toggle": null,
  "session:audio": null,
  "session:cancel": null,
  "session:finish": null,
  "session:pause": null,
  "session:resume": null,
  "session:start": null,
  "suggestions:refresh": null,
  "suggestions:use": null,
  "transcripts:reveal": null,
  "windows:drag": null,
  "windows:hide": () => emit("windows:state", { chat: false, panelTab: "answers" }),
  "windows:toggle-all": null
}

// The page then asks the "app" to capture audio, as in Tauri, and never opens the browser's microphone.
window.__TAURI_INTERNALS__ = {}

window.api = {
  platform: "darwin",
  invoke: async (channel, ...args) => {
    calls.push([channel, ...args])
    if (!(channel in answers)) console.warn(`mock: unknown channel ${channel}`)
    const answer = answers[channel] ?? null
    return typeof answer === "function" ? answer(...args) : answer
  },
  on: (channel, listener) => {
    const set = (listeners[channel] ??= new Set())
    set.add(listener)
    return () => set.delete(listener)
  }
}

window.mock = {
  calls,
  emit,
  find: (id) => {
    const found = (findingPeople) => {
      stored(id).findingPeople = findingPeople
      emit("meetings:changed")
    }
    found(true)
    setTimeout(() => found(false), 5000)
  },
  lockVoices: () => {
    window.mock.locked = true
    emit("app:notices", (answers["app:notices"] = { voices: LOCKED }))
  },
  // Two finished sentences of the other side in the live transcript. The first one gets its name a moment later.
  // window.mock.emit("transcript:named", { seg: 0, from: 1000, name: null }) takes it away, as when Ayşe is forgotten.
  hear: () => {
    const say = (text, from) => emit("session:transcript", { text, isFinal: true, speechFinal: true, confidence: 1, speaker: null, channel: "them", from, to: from + 3000 })
    say("I can send the offer on Friday.", 1000)
    say("Then we decide in May.", 5000)
    setTimeout(() => emit("transcript:named", { seg: 0, from: 1000, name: "Ayşe?" }), 800)
  },
  set: (channel, valueOrFunction) => {
    answers[channel] = valueOrFunction
  }
}
