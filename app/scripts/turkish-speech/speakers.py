#!/usr/bin/env python3
"""Measures how well the app tells people apart, for docs/turkish-speakers.md.

  python3 speakers.py <folder>                   makes the recordings
  python3 speakers.py <folder> <results.jsonl>   scores what `--people-bench` wrote about them

The recordings come from the six video calls of Real-TurnTurk, which have one channel for each of the two people:
  rec01             both mixed into one, as if they were two people on the other side
  rec01-pauses      the same, and in pauses of theirs nobody on the other side speaks for 3 to 12 s, because the user does.
                    The channel is exactly zero then, as it is in the app
  rec01-p06         one side alone, as if there were one person on the other side
  rec01+rec04       pieces of two calls in turn, mostly of 4 to 20 s, so that four people take turns
  rec01-quiet50     both mixed into one, but the second one speaks at -50 dBFS (also 40 and 60; as recorded it is about -20)
  rec01-noisy       both mixed into one, with noise 10 dB below them: a hiss (rec01, 03, 05), or a murmur of six readers of
                    FLEURS (rec02, 04, 06). They need the clips that prepare.py makes in the same folder
They go to <folder>/people/clean as recorded (only the first and the last kind) and to <folder>/people/call after Opus at
16 kbit/s.
Who speaks when is known from the data set's own track (speech_activity.csv), one value in 62.5 ms for each side. When the
results have `lines` (PEOPLE_BENCH_TEXT=tr), their words are compared with the data set's transcripts too.
Needs numpy and ffmpeg.
"""

import csv
import functools
import glob
import itertools
import json
import os
import random
import sys

import numpy as np

from prepare import CALLS, RATE, SIDES, decode, delay, dotted, download, like_a_call, pink, save, seconds, through_opus

sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from asr_wer import errors, interval, words

KINDS = ("two people", "two people with pauses", "one person", "four people", "one of two is quiet", "two people, noisy")
QUIET = (40, 50, 60)  # dB below full scale
IN_TURN = ("rec01+rec04", "rec02+rec03", "rec05+rec04")
IN_TURN_MINUTES = 8  # of each call
STEP = 62.5  # ms of a value in the track
SAMPLES = int(RATE * STEP / 1000)
NOBODY, STRANGER = -1, -2  # no voice, and a voice too many that is none of the people

# What the app does with it (the design of 2026-12-29).
ENOUGH = 0.6  # of a sentence's speech, for its person
NAMED, AHEAD = 0.55, 0.1  # live: how alike a saved person has to be, and how far ahead of the next one
TWO_PEOPLE = 1000  # ms of speech that each of two people has in a sentence of two


def kind(name: str) -> str:
    return KINDS[3 if "+" in name else 1 if name.endswith("-pauses") else 4 if "-quiet" in name else 5 if name.endswith("-noisy") else 2 if "-" in name else 0]


@functools.cache
def track(root: str, call: str) -> dict[str, np.ndarray]:
    with open(download(f"{CALLS}{call}/{call}__speech_activity.csv", f"{root}/turnturk/{call}__speech_activity.csv"), encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    speaks = {side[-3:]: np.zeros(max(int(r["frame"]) for r in rows) + 1, bool) for side in SIDES[call]}
    for r in rows:
        speaks[r["person"]][int(r["frame"])] = r["speaking"] in ("1", "True")
    return speaks


def stretches(root: str, call: str, shortest: float, longest: float) -> list[tuple[int, int]]:
    """A call cut into pieces of about so many seconds, each time in the middle of 250 ms in which nobody speaks."""
    dice = random.Random(call)
    quiet = ~np.any(list(track(root, call).values()), axis=0)
    out, start, i = [], 0, 0
    wanted = dice.uniform(shortest, longest) * 1000 / STEP
    while i + 4 < len(quiet):
        if i - start >= wanted and quiet[i : i + 4].all():
            out.append((start, i + 2))
            start, wanted = i + 2, dice.uniform(shortest, longest) * 1000 / STEP
        i += 1
    return [*out, (start, len(quiet))]


def put_together(root: str, name: str) -> list[tuple[str | None, int, int]]:
    """The pieces of a recording: a call with the steps of its track, or None for silence."""
    if kind(name) == "four people":
        a, b = name.split("+")
        limit = IN_TURN_MINUTES * 60000 / STEP
        pairs = zip(stretches(root, a, 4, 12), stretches(root, b, 4, 12))
        return [(call, *piece) for pair in pairs if pair[0][1] < limit and pair[1][1] < limit for call, piece in zip((a, b), pair)]
    call = name.split("-")[0]
    if kind(name) == "two people with pauses":
        dice = random.Random(name)
        pieces = [part for piece in stretches(root, call, 5, 20) for part in ((call, *piece), (None, 0, int(dice.uniform(3, 12) * 1000 / STEP)))]
        return pieces[:-1]
    return [(call, 0, len(next(iter(track(root, call).values()))))]


def truth(root: str, name: str) -> dict[str, np.ndarray]:
    """For each person of a recording, whether they speak in each step of it."""
    pieces = put_together(root, name)
    whole, at = sum(end - start for _, start, end in pieces), 0
    out: dict[str, np.ndarray] = {}
    for call, start, end in pieces:
        for person, speaks in track(root, call).items() if call else ():
            if kind(name) != "one person" or name.endswith(person):
                out.setdefault(person, np.zeros(whole, bool))[at : at + end - start] = speaks[start:end]
        at += end - start
    return out


@functools.cache
def transcript(root: str, call: str) -> list[tuple[float, float, str, str]]:
    """What was said in a call, in ms of its sound: (from, to, person, text)."""
    with open(download(f"{CALLS}{call}/{call}__text.csv", f"{root}/turnturk/{call}__text.csv"), encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    out = []
    for side in SIDES[call]:
        mine = [r for r in rows if r["speaker"] == side[-3:]]
        behind = delay(decode(download(f"{CALLS}{call}/{call}__{side}.webm", f"{root}/turnturk/{call}__{side}.webm")), mine)
        out += [(1000 * (seconds(r["start_time"]) - behind), 1000 * (seconds(r["end_time"]) - behind), side[-3:], dotted(r["text"].strip())) for r in mine]
    return sorted(out)


def said_in(root: str, name: str) -> list[tuple[float, float, str, str]]:
    """The same for a recording. A row belongs to the piece in which its middle is."""
    out, at = [], 0.0
    for call, start, end in put_together(root, name):
        for a, b, person, text in transcript(root, call) if call else ():
            if start * STEP <= (a + b) / 2 < end * STEP and (kind(name) != "one person" or name.endswith(person)):
                out.append((a - start * STEP + at, b - start * STEP + at, person, text))
        at += (end - start) * STEP
    return sorted(out)


def make(root: str) -> None:
    def write(condition: str, name: str, sounds: dict[str, np.ndarray]) -> None:
        pieces = [np.zeros((end - start) * SAMPLES, np.float32) if call is None else sounds[call][start * SAMPLES : end * SAMPLES] for call, start, end in put_together(root, name)]
        save(f"{root}/people/{condition}/{name}.wav", np.concatenate(pieces))

    clean, call_like = {}, {}
    for call, sides in SIDES.items():
        length = len(next(iter(track(root, call).values()))) * SAMPLES
        alone = {}
        for side in sides:
            sound = decode(download(f"{CALLS}{call}/{call}__{side}.webm", f"{root}/turnturk/{call}__{side}.webm"))[:length]
            alone[side[-3:]] = np.pad(sound, (0, length - len(sound)))
        clean[call] = np.clip(sum(alone.values()), -1, 1)
        call_like[call] = through_opus(clean[call])
        for person, sound in alone.items():
            write("call", f"{call}-{person}", {call: through_opus(sound)})
        write("call", f"{call}-pauses", call_like)
        first, second = alone.values()
        speech = second[np.repeat(track(root, call)[sides[1][-3:]], SAMPLES)]
        for level in QUIET:
            quieter = second * 10 ** (-level / 20) / np.sqrt((speech**2).mean())
            write("call", f"{call}-quiet{level}", {call: through_opus(np.clip(first + quieter, -1, 1))})
        print(f"{call}: {length / RATE / 60:.1f} minutes")
    for name in (*SIDES, *IN_TURN):
        write("clean", name, clean)
        write("call", name, call_like)
    make_noisy(root)


def make_noisy(root: str) -> None:
    readers = [decode(path) for path in sorted(glob.glob(f"{root}/clips/clean/fleurs*.wav"))[:60]]
    if not readers:
        return print("no noisy calls: prepare.py has not made its clips in this folder")
    dice = np.random.default_rng(5)

    def murmur(n: int) -> np.ndarray:
        sound = np.zeros(n, np.float32)
        for _ in range(6):
            voice = np.concatenate([readers[i] for i in dice.permutation(len(readers))])
            voice = np.resize(np.roll(voice, dice.integers(len(voice))), n)
            sound += voice / voice.std()
        return sound / sound.std()

    for i, call in enumerate(SIDES):
        sound = decode(f"{root}/people/clean/{call}.wav")
        save(f"{root}/people/call/{call}-noisy.wav", like_a_call(sound, murmur(len(sound)) if i % 2 else pink(len(sound), dice)))


def percent(part: float, whole: float) -> str:
    return f"{100 * part / max(whole, 1):.1f}%"


def parts(results: np.ndarray) -> str:
    return ", ".join(f"{what} {percent(part, results.sum())}" for what, part in zip(("right", "wrong", "nobody"), results))


class Recording:
    def __init__(self, root: str, line: dict):
        self.condition, file = line["file"].split("/")[-2:]
        self.name = file.removesuffix(".wav")
        self.turns = line["turns"]
        self.minutes, self.seconds, self.sentences, self.lines = line["audioMs"] / 60000, line["ms"] / 1000, line["sentences"], line.get("lines")
        self.remembered = line.get("remembered", [])
        speaks = truth(root, self.name)
        self.people = sorted(speaks)
        self.speaks = np.stack([speaks[p] for p in self.people])
        self.voices = max((t[2] for t in line["turns"]), default=-1) + 1
        self.heard = np.full(self.speaks.shape[1], -1)
        for start, end, voice in line["turns"]:
            self.heard[int(start / STEP) : int(end / STEP) + 1] = voice
        self.solo = self.speaks.sum(0) == 1
        # Each person gets the voice that makes the most of the time right. A person or a voice can be left over.
        counts = np.array([[(self.solo & speaks & (self.heard == v)).sum() for v in range(self.voices)] for speaks in self.speaks])
        choices = [*range(self.voices), *[None] * max(0, len(self.people) - self.voices)]
        chosen = max(itertools.permutations(choices, len(self.people)), key=lambda c: sum(counts[p, v] for p, v in enumerate(c) if v is not None))
        self.person_of = {v: p for p, v in enumerate(chosen) if v is not None}
        self.named = np.array([*map(self.person, range(self.voices)), NOBODY])[self.heard]

    def person(self, voice: int) -> int:
        return self.person_of.get(voice, STRANGER)

    def results_of(self, person: int) -> np.ndarray:
        """How many steps in which only this person speaks have the right person, a wrong one and nobody."""
        named = self.named[self.solo & self.speaks[person]]
        return np.array([(named == person).sum(), ((named != person) & (named != NOBODY)).sum(), (named == NOBODY).sum()])

    def results(self, start: float = 0, end: float = 1e12, named: int | None = None) -> np.ndarray:
        """How many steps between two moments, of those in which one person speaks, have the right person, a wrong one and
        nobody. With `named` all of them have that person."""
        part = slice(round(start / STEP), round(end / STEP))
        person = self.named[part] if named is None else np.full_like(self.named[part], named)
        result = np.where(person == NOBODY, 2, person != self.speaks[:, part].argmax(0))
        return np.bincount(result[self.solo[part]], minlength=3)

    def person_of_line(self, start: float, end: float) -> int:
        """The rule of the app: the voice that speaks longest, when it has at least ENOUGH of the speech."""
        times = np.zeros(self.voices + 1)
        for a, b, voice in self.turns:
            times[voice] += max(0, min(b, end) - max(a, start))
        return self.person(int(times.argmax())) if times.sum() and times.max() >= ENOUGH * times.sum() else NOBODY

    def cut(self, start: float, end: float) -> list[tuple[float, float]]:
        """A sentence cut where the person changes, when both speak at least a second. What others say in between for less
        than that stays with the one before."""
        runs: list[list] = []
        for a, b, voice in self.turns:
            speech = min(b, end) - max(a, start)
            if speech <= 0:
                continue
            if runs and runs[-1][0] == voice:
                runs[-1][2] += speech
            else:
                runs.append([voice, max(a, start), speech])
        long = [run for run in runs if run[2] >= TWO_PEOPLE]
        edges = [start, *(run[1] for before, run in zip(long, long[1:]) if run[0] != before[0]), end]
        return list(zip(edges, edges[1:]))

    def times(self, start: float, end: float) -> np.ndarray:
        """How long each person speaks between two moments, in ms."""
        return self.speaks[:, round(start / STEP) : round(end / STEP)].sum(1) * STEP


def score_recordings(recordings: list[Recording]) -> None:
    print("\nPeople heard, and the time in which one person speaks")
    for condition, what in itertools.product(("clean", "call"), KINDS):
        part = [r for r in recordings if r.condition == condition and kind(r.name) == what]
        for r in part:
            shares = [round(100 * (r.heard == v).sum() / max(1, (r.heard >= 0).sum())) for v in range(r.voices)]
            print(f"  {r.condition:5} {r.name:12} people {len(r.people)} heard {r.voices} {shares} | {parts(r.results())} | {r.minutes:.0f} min in {r.seconds:.1f} s")
        if part:
            print(f"  {condition}, {what}: {parts(sum(r.results() for r in part))}, right number of people in {sum(len(r.people) == r.voices for r in part)} of {len(part)}")


def score_quiet(recordings: list[Recording]) -> None:
    for level in QUIET:
        part = [r for r in recordings if r.name.endswith(f"-quiet{level}")]
        if not part:
            continue
        quiet = [r.people.index(SIDES[r.name.split("-")[0]][1][-3:]) for r in part]
        each = ", ".join(f"{r.results_of(p)[0] / r.results_of(p).sum():.0%}" for r, p in zip(part, quiet))
        print(f"  the one at -{level} dBFS: {parts(sum(r.results_of(p) for r, p in zip(part, quiet)))}; right in each: {each}")
        print(f"    the other one: {parts(sum(r.results_of(1 - p) for r, p in zip(part, quiet)))}; right number of people in {sum(r.voices == 2 for r in part)} of {len(part)}")


def score_sentences(recordings: list[Recording]) -> None:
    """Sentences as the app cuts them, and what becomes of them when each gets one person."""
    shares, two, heard_two, results, whole, cut, sentences_cut, pieces = [], [], [], {}, np.zeros(3), np.zeros(3), 0, 0
    for r in recordings:
        for s in r.sentences:
            times = r.times(s["from"], s["to"])
            if times.sum() == 0:
                continue  # the track knows of nobody
            share = times.max() / times.sum()
            shares.append(share)
            two.append((times >= TWO_PEOPLE).sum() >= 2)
            heard_two.append(sum(v[1] >= TWO_PEOPLE for v in s["voices"]) >= 2)
            named = r.person_of_line(s["from"], s["to"])
            result = "none" if named == NOBODY else "right" if named == times.argmax() else "wrong"
            results.setdefault("one person has 60%" if share >= ENOUGH else "nobody has 60%", {"right": 0, "wrong": 0, "none": 0})[result] += 1
            whole += r.results(s["from"], s["to"], named)
            lines = r.cut(s["from"], s["to"])
            cut += sum(r.results(a, b, r.person_of_line(a, b)) for a, b in lines)
            if len(lines) > 1:
                sentences_cut += 1
                pieces += len(lines)
    shares, n = np.array(shares), len(shares)
    print(f"  {n} sentences. The longest speaker has " + ", ".join(f"{text}: {percent(((shares >= low) & (shares < high)).sum(), n)}" for text, low, high in (("all of it", 1, 2), ("90 to 100%", 0.9, 1), ("75 to 90%", 0.75, 0.9), ("60 to 75%", 0.6, 0.75), ("less", 0, 0.6))))
    print(f"  two people of at least 1 s each: {sum(two)} = {percent(sum(two), n)}; the model hears two such voices in {sum(heard_two)} = {percent(sum(heard_two), n)}, {sum(a and b for a, b in zip(two, heard_two))} of them the same")
    for title, result in results.items():
        total = sum(result.values())
        print(f"  {title} ({total}): " + ", ".join(f"{what} {count} = {percent(count, total)}" for what, count in result.items()))
    hours = sum(r.minutes for r in recordings) / 60
    print(f"  the time in which one person speaks, when each sentence has one person: {parts(whole)}")
    print(f"  the same when a sentence is cut where both speak at least 1 s: {parts(cut)}; {sentences_cut} sentences = {percent(sentences_cut, n)} are cut into {pieces} pieces, {pieces / hours:.0f} in an hour")


def together(rows: list, lines: list) -> list[tuple[float, float]]:
    """The stretches of a recording that begin and end where nothing that was said goes over the pause between two lines."""
    borders = [(a[1] + b[0]) / 2 for a, b in zip(lines, lines[1:]) if not any(r[0] < a[1] - 400 and r[1] > b[0] + 400 for r in rows)]
    return list(zip([0.0, *borders], [*borders, float("inf")]))


def score_words(root: str, recordings: list[Recording]) -> None:
    """The words of the lines, once with one person for each sentence and once cut. A word under a wrong name is missing at the
    one who said it, and too many at the other one."""
    part = [r for r in recordings if r.lines]
    if not part:
        return
    wrong, named = [], {"whole": [], "cut": []}
    for r in part:
        rows = said_in(root, r.name)
        for start, end in together(rows, r.lines["whole"]):
            here = [row for row in rows if start <= (row[0] + row[1]) / 2 < end]
            total = len(words(" ".join(row[3] for row in here)))
            for way, results in named.items():
                lines = [line for line in r.lines[way] if start <= (line[0] + line[1]) / 2 < end]
                texts = [" ".join(line[3] for line in lines if line[2] is not None and r.person(line[2]) == p) for p in range(len(r.people))]
                results.append((sum(errors(words(" ".join(row[3] for row in here if row[2] == person)), words(text)) for person, text in zip(r.people, texts)), total))
            wrong.append((errors(words(" ".join(row[3] for row in here)), words(" ".join(line[3] for line in lines))), total))
    text = lambda clips: "{:.1f}% ({:.1f} to {:.1f})".format(*interval(clips))
    print(f"  words: {sum(n for _, n in wrong)} in {len(wrong)} stretches, wrong {text(wrong)}")
    print(f"  words that are wrong or under a wrong name: one person for each sentence {text(named['whole'])}, cut {text(named['cut'])}, difference {text([(b[0] - a[0], a[1]) for a, b in zip(named['whole'], named['cut'])])}")
    print(f"  {sum(len(r.lines['whole']) for r in part)} sentences became {sum(len(r.lines['cut']) for r in part)} lines")
    for way, title in (("whole", "one person for each sentence"), ("cut", "cut")):
        time = sum(r.results(start, end, NOBODY if voice is None else r.person(voice)) for r in part for start, end, voice, _ in r.lines[way])
        print(f"  the time in which one person speaks, in these lines, {title}: {parts(time)}")


def score_alike(recordings: list[Recording], pairs: list) -> None:
    same, other = [], []
    for a, v, b, w, alike in pairs:
        first, second = recordings[a], recordings[b]
        if {kind(first.name), kind(second.name)} != {"two people"} or first.name == second.name or v not in first.person_of or w not in second.person_of:
            continue
        (same if first.people[first.person_of[v]] == second.people[second.person_of[w]] else other).append(alike)
    if same and other:
        print(f"\nVoices of two calls: the same person at least {min(same):.2f}, median {np.median(same):.2f} (n={len(same)}); two people at most {max(other):.2f}, median {np.median(other):.2f} (n={len(other)})")


def score_remembered(recordings: list[Recording]) -> None:
    """The voice that "Remember this voice" saves of a person, against the voices of the other calls."""
    same, other, lengths, times = [], [], [], []
    for number, r in enumerate(recordings):
        for voice, heard in r.remembered:
            if kind(r.name) != "two people" or voice not in r.person_of or not heard:
                continue
            lengths.append(heard["audioMs"] / 1000)
            times.append(heard["ms"])
            for file, theirs, alike in heard["alike"]:
                o = recordings[file]
                if kind(o.name) == "two people" and theirs in o.person_of:
                    (same if o.people[o.person_of[theirs]] == r.people[r.person_of[voice]] else other).append(alike)
    if same and other:
        print(f"\nVoices as the app saves them, from {min(lengths):.0f} to {max(lengths):.0f} s of sound, half of them in {np.median(times):.0f} ms, against the voices of the other calls: the same person at least {min(same):.2f}, median {np.median(same):.2f} (n={len(same)}); two people at most {max(other):.2f}, median {np.median(other):.2f} (n={len(other)})")


def score_alone(recordings: list[Recording], pairs: list, most: int) -> None:
    """Each sentence by itself against everybody from the other calls, as if all of them were saved: as the mean of their
    voices from so many calls at most, like the app."""
    between = {frozenset(((a, v), (b, w))): value for a, v, b, w, value in pairs}
    rows = []
    for number, r in enumerate(recordings):
        saved: dict[str, list[tuple[int, int]]] = {}
        for other, o in enumerate(recordings):
            if o.name != r.name and kind(o.name) == kind(r.name) == "two people":
                for voice, person in o.person_of.items():
                    saved.setdefault(o.people[person], []).append((other, voice))
        saved = {person: voices[:most] for person, voices in saved.items()}
        length = {person: np.sqrt(sum(1 if a == b else between[frozenset((a, b))] for a in voices for b in voices)) for person, voices in saved.items()}
        for s in r.sentences:
            times = r.times(s["from"], s["to"])
            if not s.get("alone") or not saved or times.sum() == 0:
                continue
            alike = {(file, voice): value for file, voice, value in s["alone"]["alike"]}
            ranked = sorted(((sum(alike[where] for where in voices) / length[person], person) for person, voices in saved.items()), reverse=True)
            speakers = [r.people[p] for p in np.argsort(-times) if times[p]]
            rows.append((s["to"] - s["from"], speakers, speakers[0] in saved, times.max() / times.sum(), ranked, s["alone"]["ms"]))
    if not rows:
        return
    print(f"\nEach sentence by itself, everybody else saved from {most} other calls at most")
    for title, chosen in (("one person has at least 90% of it", [x for x in rows if x[3] >= 0.9]), ("all sentences", rows)):
        print(f"  {title}")
        for low, high in ((1, 2), (2, 4), (4, 8), (8, 99)):
            part = [x for x in chosen if low * 1000 <= x[0] < high * 1000]
            known = sum(x[2] for x in part)
            print(f"    {low} to {high} s, {len(part)} sentences, {known} of a saved person, half of them in {np.median([x[5] for x in part]) if part else 0:.0f} ms")
            for least in (0.45, 0.5, NAMED, 0.6):
                named = [(speakers, ranked[0][1]) for _, speakers, _, _, ranked, _ in part if ranked[0][0] >= least and ranked[0][0] - ranked[1][0] >= AHEAD]
                right = sum(name == speakers[0] for speakers, name in named)
                other = sum(name in speakers[1:] for speakers, name in named)
                print(f"      from {least:.2f}: named {percent(right, known)} of them; {other} sentences have the name of the other one who speaks in them, {len(named) - right - other} of somebody who does not")


def score(root: str, results: str) -> None:
    with open(results, encoding="utf-8") as f:
        lines = [json.loads(line) for line in f]
    recordings = [Recording(root, line) for line in lines if "file" in line]
    score_recordings(recordings)
    score_quiet(recordings)
    for condition, what in itertools.product(("clean", "call"), KINDS):
        part = [r for r in recordings if r.condition == condition and kind(r.name) == what]
        if part:
            print(f"\nSentences of the app, {condition}, {what}")
            score_sentences(part)
            score_words(root, part)
    pairs = [pair for line in lines for pair in line.get("alike", [])]
    score_alike(recordings, pairs)
    score_remembered(recordings)
    for most in (1, 10):
        score_alone(recordings, pairs, most)


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    make(os.path.abspath(sys.argv[1])) if len(sys.argv) == 2 else score(os.path.abspath(sys.argv[1]), sys.argv[2])
