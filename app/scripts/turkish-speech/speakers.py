#!/usr/bin/env python3
"""Measures how well the app tells people apart, for docs/turkish-speakers.md.

  python3 speakers.py <folder>                   makes the recordings
  python3 speakers.py <folder> <results.jsonl>   scores what `--people-bench` wrote about them

The recordings are the six video calls of Real-TurnTurk, both sides mixed into one as if they were two people on the
other side, and three pairs of them joined to calls of four people (8 minutes of each):
  <folder>/people/clean/<name>.wav   as recorded
  <folder>/people/call/<name>.wav    the same through Opus at 16 kbit/s
Who speaks when is known from the data set's own track (speech_activity.csv), one value in 62.5 ms for each side.
Needs numpy and ffmpeg.
"""

import csv
import itertools
import json
import os
import sys

import numpy as np

from prepare import CALLS, RATE, SIDES, decode, download, save, through_opus

JOINED = (("rec01", "rec04"), ("rec02", "rec03"), ("rec05", "rec04"))
JOINED_SECONDS = 480
STEP = 62.5  # ms of a value in the track
NOBODY, STRANGER = -1, -2  # no voice, and a voice too many that is none of the people

# What the app does with it (the design of 2026-12-29).
ENOUGH = 0.6  # of a sentence's speech, for its person
NAMED, AHEAD = 0.55, 0.1  # live: how alike a saved person has to be, and how far ahead of the next one
TWO_PEOPLE = 1000  # ms of speech that each of two people has in a sentence of two


def track(root: str, call: str) -> dict[str, np.ndarray]:
    with open(download(f"{CALLS}{call}/{call}__speech_activity.csv", f"{root}/turnturk/{call}__speech_activity.csv"), encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    speaks = {side[-3:]: np.zeros(max(int(r["frame"]) for r in rows) + 1, bool) for side in SIDES[call]}
    for r in rows:
        speaks[r["person"]][int(r["frame"])] = r["speaking"] in ("1", "True")
    return speaks


def truth(root: str, name: str) -> dict[str, np.ndarray]:
    """For each person of a recording, whether they speak in each step of it."""
    if "+" not in name:
        return track(root, name)
    steps = int(JOINED_SECONDS * 1000 / STEP)
    out: dict[str, np.ndarray] = {}
    for n, call in enumerate(name.split("+")):
        for person, speaks in track(root, call).items():
            out.setdefault(person, np.zeros(2 * steps, bool))[n * steps : (n + 1) * steps] = speaks[:steps]
    return out


def make(root: str) -> None:
    calls = {}
    for call, sides in SIDES.items():
        a, b = (decode(download(f"{CALLS}{call}/{call}__{side}.webm", f"{root}/turnturk/{call}__{side}.webm")) for side in sides)
        track(root, call)
        mixed = np.zeros(max(len(a), len(b)), np.float32)
        mixed[: len(a)] += a
        mixed[: len(b)] += b
        calls[call] = np.clip(mixed, -1, 1)
    for a, b in JOINED:
        calls[f"{a}+{b}"] = np.concatenate([calls[call][: JOINED_SECONDS * RATE] for call in (a, b)])
    for name, sound in calls.items():
        save(f"{root}/people/clean/{name}.wav", sound)
        save(f"{root}/people/call/{name}.wav", through_opus(sound))
        print(f"{name}: {len(sound) / RATE / 60:.1f} minutes")


def percent(part: float, whole: float) -> str:
    return f"{100 * part / max(whole, 1):.1f}%"


def parts(results: np.ndarray) -> str:
    return ", ".join(f"{what} {percent(part, results.sum())}" for what, part in zip(("right", "wrong", "nobody"), results))


def pieces(turns: list, start: float, end: float) -> int:
    """Into how many a sentence is cut where the person changes. Who says less than a second in between is no reason."""
    voices = [voice for a, b, voice in turns if min(b, end) - max(a, start) >= TWO_PEOPLE]
    return sum(1 for _ in itertools.groupby(voices))


class Recording:
    def __init__(self, root: str, line: dict):
        self.condition, file = line["file"].split("/")[-2:]
        self.name = file.removesuffix(".wav")
        self.turns = line["turns"]
        self.minutes, self.seconds, self.sentences = line["audioMs"] / 60000, line["ms"] / 1000, line["sentences"]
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

    def results(self, start: float = 0, end: float = 1e12, named: int | None = None) -> np.ndarray:
        """How many steps between two moments, of those in which one person speaks, have the right person, a wrong one and
        nobody. With `named` all of them have that person."""
        part = slice(round(start / STEP), round(end / STEP))
        person = self.named[part] if named is None else np.full_like(self.named[part], named)
        result = np.where(person == NOBODY, 2, person != self.speaks[:, part].argmax(0))
        return np.bincount(result[self.solo[part]], minlength=3)

    def times(self, start: float, end: float) -> np.ndarray:
        """How long each person speaks between two moments, in ms."""
        return self.speaks[:, round(start / STEP) : round(end / STEP)].sum(1) * STEP


def score_recordings(recordings: list[Recording]) -> None:
    print("\nPeople heard, and the time in which one person speaks")
    for r in recordings:
        shares = [round(100 * (r.heard == v).sum() / max(1, (r.heard >= 0).sum())) for v in range(r.voices)]
        print(f"  {r.condition:5} {r.name:11} people {len(r.people)} heard {r.voices} {shares} | {parts(r.results())} | {r.minutes:.0f} min in {r.seconds:.1f} s")
    print(f"  together: {parts(sum(r.results() for r in recordings))}")


def score_sentences(recordings: list[Recording]) -> None:
    """Sentences as the app cuts them, and what becomes of them when each gets one person."""
    shares, two, heard_two, results, whole, cut, again = [], [], [], {}, np.zeros(3), np.zeros(3), 0
    for r in recordings:
        for s in r.sentences:
            times = r.times(s["from"], s["to"])
            if times.sum() == 0:
                continue  # the track knows of nobody
            share = times.max() / times.sum()
            shares.append(share)
            two.append(np.sort(times)[-2] >= TWO_PEOPLE)
            heard_two.append(sum(v[1] >= TWO_PEOPLE for v in s["voices"]) >= 2)
            named = r.person(s["voices"][0][0]) if s["voices"] and s["voices"][0][2] >= ENOUGH else NOBODY
            result = "none" if named == NOBODY else "right" if named == times.argmax() else "wrong"
            kind = "one person has 60%" if share >= ENOUGH else "nobody has 60%"
            results.setdefault(kind, {"right": 0, "wrong": 0, "none": 0})[result] += 1
            as_one = r.results(s["from"], s["to"], named)
            whole += as_one
            cut += r.results(s["from"], s["to"]) if heard_two[-1] else as_one
            again += pieces(r.turns, s["from"], s["to"]) if heard_two[-1] else 0
    shares, n = np.array(shares), len(shares)
    print(f"  {n} sentences. The longest speaker has " + ", ".join(f"{text}: {percent(((shares >= low) & (shares < high)).sum(), n)}" for text, low, high in (("all of it", 1, 2), ("90 to 100%", 0.9, 1), ("75 to 90%", 0.75, 0.9), ("60 to 75%", 0.6, 0.75), ("less", 0, 0.6))))
    print(f"  two people of at least 1 s each: {sum(two)} = {percent(sum(two), n)}; the model hears two such voices in {sum(heard_two)} = {percent(sum(heard_two), n)}, {sum(a and b for a, b in zip(two, heard_two))} of them the same")
    for kind, result in results.items():
        total = sum(result.values())
        print(f"  {kind} ({total}): " + ", ".join(f"{what} {count} = {percent(count, total)}" for what, count in result.items()))
    print(f"  the time in which one person speaks, when each sentence has one person: {parts(whole)}")
    hours = sum(r.minutes for r in recordings) / 60
    print(f"  the same when those with two voices are cut: {parts(cut)}; that makes {again} pieces of {sum(heard_two)} sentences, {again / hours:.0f} in an hour")


def score_alike(recordings: list[Recording], pairs: list) -> None:
    same, other = [], []
    for a, v, b, w, alike in pairs:
        first, second = recordings[a], recordings[b]
        if "+" in first.name + second.name or first.name == second.name or v not in first.person_of or w not in second.person_of:
            continue
        (same if first.people[first.person_of[v]] == second.people[second.person_of[w]] else other).append(alike)
    if same and other:
        print(f"\nVoices of two calls: the same person at least {min(same):.2f}, median {np.median(same):.2f} (n={len(same)}); two people at most {max(other):.2f}, median {np.median(other):.2f} (n={len(other)})")


def score_alone(recordings: list[Recording]) -> None:
    """Each sentence by itself against one voice of everybody from another call, as if all of them were saved."""
    rows = []
    for number, r in enumerate(recordings):
        saved: dict[str, tuple[int, int]] = {}
        for other, o in enumerate(recordings):
            if o.name != r.name and "+" not in o.name + r.name:
                for voice, person in o.person_of.items():
                    saved.setdefault(o.people[person], (other, voice))
        for s in r.sentences:
            times = r.times(s["from"], s["to"])
            if not s.get("alone") or not saved or times.sum() == 0:
                continue
            alike = {(file, voice): value for file, voice, value in s["alone"]["alike"]}
            ranked = sorted(((alike[where], person) for person, where in saved.items()), reverse=True)
            speakers = [r.people[p] for p in np.argsort(-times) if times[p]]
            rows.append((s["to"] - s["from"], speakers, speakers[0] in saved, times.max() / times.sum(), ranked, s["alone"]["ms"]))
    if not rows:
        return
    print("\nEach sentence by itself, everybody else saved from another call")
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
    for condition in ("clean", "call"):
        for title, joined in (("two people", (False,)), ("four people", (True,)), ("all", (False, True))):
            part = [r for r in recordings if r.condition == condition and ("+" in r.name) in joined]
            if part:
                print(f"\nSentences of the app, {condition}, {title}")
                score_sentences(part)
    score_alike(recordings, [pair for line in lines for pair in line.get("alike", [])])
    score_alone(recordings)


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    make(os.path.abspath(sys.argv[1])) if len(sys.argv) == 2 else score(os.path.abspath(sys.argv[1]), sys.argv[2])
