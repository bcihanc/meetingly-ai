#!/usr/bin/env python3
"""Measures the echo remover (src-tauri/src/echo.rs) on Turkish calls. The numbers are in docs/echo.md.

  python3 echo.py <folder> <meetingly> <folder with the models>

Each of the six Real-TurnTurk calls gives two microphones: one person as recorded, with the other one through a made-up
loudspeaker and room. `--clean-echo` cleans the whole call, then clips are cut out of it and written by the app
(`--asr-bench`). Prints how many of the other side's words land under "You", and the word errors of the user's own
speech. Needs numpy and ffmpeg. Everything is kept in the folder, so a second run only measures what is missing.

The clips of a call are of three kinds:
  them   only the other side speaks. Every word that is written is one too many
  you    only the user speaks
  both   the user speaks, and the other side at least a fifth of the time
In the first two the few sounds of the silent side are taken out of the recording. A clip of which something is taken
out that way is not used. The conditions:
  apart       the user as recorded: no echo and no remover, the best that can be reached
  headphones  no echo, but the remover works
  loud        the echo as loud as the user, before and after the remover (loud-raw, loud-clean)
  quiet       the same, 12 dB softer
  hard        10 dB louder than the user, through an overdriven loudspeaker and a large bare room, into a microphone
              whose clock is 50 millionths slower
"""

import csv
import json
import os
import random
import subprocess
import sys
import wave

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
from asr_wer import errors, interval, load_results, words  # noqa: E402
from prepare import CALLS, FRAME, RATE, SEED, SIDES, cut_times, decode, download, loudness, save, speech_level  # noqa: E402

DELAYS = (30, 120, 250)  # ms from the sound to its echo, one after the other for the microphones
LEVELS = {"loud": 0, "quiet": -12}  # dB against the user's own voice
HARD = 10
SLOWER = 50e-6
# How many clips of each kind are written in each condition, always the first ones of the same order.
CONDITIONS = {
    "them": {"loud-raw": 60, "loud-clean": 60, "quiet-raw": 60, "quiet-clean": 60, "hard-raw": 60, "hard-clean": 60},
    "you": {"apart": 80, "headphones": 80, "loud-clean": 80},
    "both": {"apart": 180, "headphones": 180, "loud-raw": 60, "loud-clean": 60, "hard-raw": 60, "hard-clean": 60},
}
AT_ONCE = 3


def through_a_room(sound: np.ndarray, delay_ms: int, dice: np.random.Generator, hard: bool = False) -> np.ndarray:
    """A small loudspeaker, which leaves out the low notes and distorts the loud ones, and 60 reflections in 200 ms, or
    150 in 500 ms."""
    distorts, reflections, length, fades = (1.5, 150, RATE // 2, 2700) if hard else (4, 60, RATE // 5, 900)
    spectrum = np.fft.rfft(sound)
    spectrum *= 1 / (1 + (200 / np.maximum(np.fft.rfftfreq(len(sound), 1 / RATE), 1)) ** 4)
    played = np.fft.irfft(spectrum, len(sound))
    loud = distorts * speech_level(played)
    played = np.tanh(played / loud) * loud
    way = np.zeros(delay_ms * RATE // 1000 + length + 1)
    way[delay_ms * RATE // 1000] = 1
    for _ in range(reflections):
        behind = dice.uniform(0, length)
        way[delay_ms * RATE // 1000 + int(behind)] += dice.choice((-1, 1)) * 0.5 * np.exp(-behind / fades)
    size = 2 ** int(np.ceil(np.log2(len(sound) + len(way))))
    return np.fft.irfft(np.fft.rfft(played, size) * np.fft.rfft(way, size), size)[: len(sound)].astype(np.float32)


def save_stereo(path: str, left: np.ndarray, right: np.ndarray) -> None:
    with wave.open(path, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(np.stack([left, right], 1), -1, 1) * 32767).round().astype("<i2").tobytes())


def activity(sound: np.ndarray) -> np.ndarray:
    db = 20 * np.log10(loudness(sound, FRAME) + 1e-6)
    return db > np.percentile(db, 95) - 28


def make(root: str, app: str) -> None:
    order = random.Random(SEED)
    found: dict[str, list] = {"them": [], "you": [], "both": []}
    calls = {}
    for call, sides in SIDES.items():
        with open(download(f"{CALLS}{call}/{call}__text.csv", f"{root}/turnturk/{call}__text.csv"), encoding="utf-8") as f:
            transcript = list(csv.DictReader(f))
        sound = [decode(download(f"{CALLS}{call}/{call}__{s}.webm", f"{root}/turnturk/{call}__{s}.webm")) for s in sides]
        n = min(map(len, sound))
        sound = [s[:n].copy() for s in sound]
        active = [activity(s) for s in sound]
        taken_out = [np.zeros(len(a), bool) for a in active]
        of_call = []  # the kind, whose microphone it is, who is written, from, to, what was said
        for me, side in enumerate(sides):
            for text, a, b in cut_times(sound[me], [r for r in transcript if r["speaker"] == side[-3:]]):
                if b > n:
                    continue
                if active[1 - me][a // FRAME : b // FRAME].mean() >= 0.2:
                    of_call.append(("both", me, me, a, b, text))
                else:
                    sound[1 - me][a:b] = 0
                    taken_out[1 - me][a // FRAME : b // FRAME + 1] = True
                    of_call += [("you", me, me, a, b, text), ("them", 1 - me, me, a, b, text)]
        for kind, me, speaker, a, b, text in of_call:
            whole = not (active[speaker] & taken_out[speaker])[a // FRAME : b // FRAME].any()
            found[kind].append((whole, call, me, a, b, text))
        calls[call] = sound

    clips: dict[tuple[str, int], list] = {}
    lists: dict[str, list] = {}
    for kind, all_of_it in found.items():
        order.shuffle(all_of_it)
        chosen = [(f"{kind}{k:03d}", *clip) for k, (whole, *clip) in enumerate(all_of_it) if whole]
        for k, (name, call, me, a, b, text) in enumerate(chosen[: max(CONDITIONS[kind].values())]):
            clips.setdefault((call, me), []).append((kind, k, name, a, b))
            for condition, number in CONDITIONS[kind].items():
                if k < number:
                    lists.setdefault(f"{kind}-{condition}", []).append(f"{root}/echo/{condition}/{name}.wav\t{text}\n")
        print(f"{kind}: {len(chosen)} clips to choose from, {len(all_of_it) - len(chosen)} left out")

    def cut(condition: str, microphone: np.ndarray, of: list) -> None:
        for kind, k, name, a, b in of:
            if k < CONDITIONS[kind].get(condition, 0):
                # What the other side said last arrives after the clip's end.
                save(f"{root}/echo/{condition}/{name}.wav", microphone[a : b + (RATE * 3 // 10 if kind == "them" else 0)])

    def cleaned(microphone: np.ndarray, other: np.ndarray) -> np.ndarray:
        both, out = f"{root}/echo/both.wav", f"{root}/echo/out.wav"
        save_stereo(both, microphone, other)
        subprocess.run([app, "--clean-echo", both, out], check=True)
        return decode(out)

    os.makedirs(f"{root}/echo", exist_ok=True)
    dice = np.random.default_rng(SEED)
    for number, (call, me) in enumerate((call, me) for call in SIDES for me in (0, 1)):
        you, them = calls[call][me], calls[call][1 - me]
        you = you + dice.standard_normal(len(you)).astype(np.float32) * 0.0002  # the noise of the microphone itself
        of = clips.get((call, me), [])
        cut("apart", you, of)
        cut("headphones", cleaned(you, them), of)
        delay = DELAYS[number % 3]
        echo = through_a_room(them, delay, dice)
        echo *= speech_level(you) / speech_level(echo)
        line = f"{call} {SIDES[call][me]}, {delay} ms:"
        heard = {level: np.clip(you + echo * 10 ** (db / 20), -1, 1) for level, db in LEVELS.items()}
        echo = through_a_room(them, delay, np.random.default_rng([SEED, number]), hard=True)
        echo *= 10 ** (HARD / 20) * speech_level(you) / speech_level(echo)
        at = np.arange(len(you)) * (1 + SLOWER)
        heard["hard"] = np.interp(at, np.arange(len(you)), np.clip(you + echo, -1, 1)).astype(np.float32)
        for level, microphone in heard.items():
            clean = cleaned(microphone, them)
            cut(f"{level}-raw", microphone, of)
            cut(f"{level}-clean", clean, of)
            alone = [np.concatenate([s[a:b] for kind, _, _, a, b in of if kind == "them"] or [np.ones(1)]) for s in (microphone, clean)]
            line += f"  {level} {20 * np.log10(np.sqrt((alone[1] ** 2).mean() / (alone[0] ** 2).mean())):.1f} dB"
        print(line)
    os.makedirs(f"{root}/lists", exist_ok=True)
    for name, lines in lists.items():
        with open(f"{root}/lists/echo-{name}.tsv", "w", encoding="utf-8") as f:
            f.writelines(lines)


def transcribe(root: str, app: str, models: str) -> None:
    """Every list through the app, a few at the same time."""
    library = os.path.join(HERE, "..", "..", "vendor", "transcribe", "mac-arm64")
    live = os.path.join(models, "nemotron-3.5-asr-streaming-0.6b-Q5_K_M.gguf")
    os.makedirs(f"{root}/results", exist_ok=True)
    waiting = [f"{kind}-{condition}" for kind, of in CONDITIONS.items() for condition in of]
    waiting = [name for name in waiting if not os.path.exists(f"{root}/results/{name}.jsonl")]
    running: list = []
    while waiting or running:
        while waiting and len(running) < AT_ONCE:
            name = waiting.pop(0)
            out = open(f"{root}/results/{name}.part", "w", encoding="utf-8")
            running.append((name, out, subprocess.Popen([app, "--asr-bench", f"{root}/lists/echo-{name}.tsv", library, live, "app", "tr"], stdout=out)))
        name, out, process = running.pop(0)
        if process.wait():
            sys.exit(f"{name} failed")
        out.close()
        os.rename(f"{root}/results/{name}.part", f"{root}/results/{name}.jsonl")


def score(root: str) -> None:
    def counted(kind: str, condition: str) -> list[tuple[int, int]]:
        results = load_results(f"{root}/results/{kind}-{condition}.jsonl")
        with open(f"{root}/lists/echo-{kind}-{condition}.tsv", encoding="utf-8") as f:
            rows = [line.rstrip("\n").split("\t") for line in f]
        out = []
        for path, text in rows:
            said, written = words(text), words(results[path]["refined"])
            out.append((len(written) if kind == "them" else errors(said, written), len(said)))
        return out

    what = {"them": "words under You per 100 words of the other side", "you": "own word errors, the user alone", "both": "own word errors, both speak"}
    for kind, conditions in CONDITIONS.items():
        rows = {condition: counted(kind, condition) for condition in conditions}
        print(what[kind])
        for condition, clips in rows.items():
            print("  {:12} {:5.1f}  ({:.1f} to {:.1f})  {} clips, {} words".format(condition, *interval(clips), len(clips), sum(n for _, n in clips)))
        for a, b in (("headphones", "apart"), ("loud-clean", "apart"), ("loud-clean", "loud-raw"), ("quiet-clean", "quiet-raw")):
            if a in rows and b in rows:
                change = [(x - y, n) for (x, n), (y, _) in zip(rows[a], rows[b])]  # of the clips that both have
                print("  {:24} {:+5.1f}  ({:+.1f} to {:+.1f})".format(f"{a} - {b}", *interval(change)))


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    folder, meetingly, model_folder = map(os.path.abspath, sys.argv[1:])
    if not os.path.exists(f"{folder}/lists/echo-them-loud-raw.tsv"):
        make(folder, meetingly)
    transcribe(folder, meetingly, model_folder)
    score(folder)
