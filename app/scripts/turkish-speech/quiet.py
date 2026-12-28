#!/usr/bin/env python3
"""Makes the clips in which nobody speaks, for docs/turkish-speech.md.

  python3 quiet.py <folder>

  lists/noise30.tsv   30 made-up sounds: silence, noise, hum, music, ringing, keyboards, breath
  lists/sounds.tsv    recorded sounds from the evaluation part of FSD50K: keyboards, breath, coughs, laughter, music,
                      doors, traffic, animals and more. Only clips under CC0 or CC BY without any speech.
                      clips/noise/SOURCES.tsv names the author and the licence of each
Needs numpy and ffmpeg. The clips are always the same.
"""

import csv
import json
import os
import random
import sys
import wave

import numpy as np

from prepare import RATE, decode, download, save

SOUNDS = "https://huggingface.co/datasets/Fhrozen/FSD50k/resolve/main/"
WANTED = {
    "Computer_keyboard": 12, "Breathing": 10, "Cough": 8, "Sneeze": 4, "Gasp": 3, "Laughter": 8, "Music": 16, "Ringtone": 5, "Mechanical_fan": 6, "Traffic_noise_and_roadway_noise": 6,
    "Engine": 4, "Door": 5, "Knock": 4, "Walk_and_footsteps": 5, "Writing": 4, "Crumpling_and_crinkling": 4, "Dishes_and_pots_and_pans": 4, "Water_tap_and_faucet": 4, "Bark": 4, "Meow": 3,
    "Bird": 3, "Rain": 4, "Wind": 4, "Chewing_and_mastication": 4, "Clock": 3, "Siren": 3, "Tap": 4, "Printer": 3, "Microwave_oven": 3, "Clapping": 3, "Zipper_(clothing)": 2,
}  # fmt: skip
VOICES = {
    "Speech", "Human_voice", "Singing", "Shout", "Yell", "Screaming", "Whispering", "Conversation", "Crowd", "Chatter", "Speech_synthesizer", "Human_group_actions", "Cheering", "Applause",
    "Laughter", "Crying_and_sobbing",
}  # fmt: skip
ALLOWED = {"Laughter": {"Human_voice", "Laughter"}, "Clapping": {"Human_group_actions"}}
# A title or tag with one of these can mean words that the labels do not mention.
MAYBE_WORDS = ("talk", "speech", "voice", "speak", "sing", "vocal", "word", "crowd", "people", "convers", "radio", "tv", "rap", "choir", "say", "restaurant", "cafe")


def made_up(root: str) -> list[str]:
    noise = np.random.default_rng(7)
    paths = []

    def add(name: str, sound: np.ndarray, peak: float) -> None:
        paths.append(f"{root}/clips/noise/{name}.wav")
        sound = sound / max(1e-9, np.abs(sound).max()) * peak if peak else sound * 0
        # Cut to whole numbers, not rounded.
        save(paths[-1], np.trunc(sound * 32767) / 32767)

    def time(s: float) -> np.ndarray:
        return np.arange(int(s * RATE)) / RATE

    def coloured(s: int, fall: float) -> np.ndarray:
        spectrum = np.fft.rfft(noise.standard_normal(s * RATE))
        k = np.arange(len(spectrum))
        k[0] = 1
        return np.fft.irfft(spectrum / k**fall, s * RATE)

    def tone(hz: float, s: float, overtones: tuple = (1, 0.5, 0.25, 0.12)) -> np.ndarray:
        return sum(a * np.sin(2 * np.pi * hz * (i + 1) * time(s)) for i, a in enumerate(overtones)) * np.exp(-2 * time(s) / s)

    def note(n: int) -> float:
        return 440 * 2 ** ((n - 69) / 12)

    def chords(notes: list, s: float) -> np.ndarray:
        return np.concatenate([sum(tone(note(n), s) for n in chord) for chord in notes])

    for i, s in enumerate((3, 12, 28)):
        add(f"silence{i}", np.zeros(s * RATE), 0)
    for i, (s, peak) in enumerate([(4, 0.002), (10, 0.004), (25, 0.01)]):
        add(f"room{i}", coloured(s, 0.7), peak)
    for i, (s, fall, peak) in enumerate([(5, 0, 0.05), (15, 0, 0.2), (5, 0.5, 0.1), (20, 0.5, 0.3), (10, 1, 0.3), (28, 1, 0.5)]):
        add(f"noise{i}", coloured(s, fall), peak)
    for i, (s, hz) in enumerate([(8, 50), (20, 120)]):
        add(f"hum{i}", sum(np.sin(2 * np.pi * hz * k * time(s)) / k for k in (1, 2, 3, 5)) + coloured(s, 0.5) * 20, 0.2)

    a_minor = [(57, 60, 64), (53, 57, 60), (60, 64, 67), (55, 59, 62)]
    add("music0", chords([(60, 64, 67), (57, 60, 64), (65, 69, 72), (67, 71, 74)] * 2, 1.0), 0.4)
    add("music1", chords(a_minor * 3, 2.0), 0.4)
    add("music2", np.concatenate([tone(note(n), 0.25) for n in noise.choice([60, 62, 64, 67, 69, 72], 48)]), 0.4)
    add("music3", np.concatenate([tone(note(n), 0.5, (1, 0, 0.33, 0, 0.2)) for n in noise.choice([48, 51, 53, 55, 58, 60, 63], 40)]), 0.4)
    beat = np.zeros(16 * RATE)
    for k in range(32):
        at, n = k * RATE // 2, RATE // 8
        drum = np.sin(2 * np.pi * 60 * np.arange(n) / RATE) if k % 2 == 0 else noise.standard_normal(n) * 0.4
        beat[at : at + n] += drum * np.exp(-np.arange(n) / 1200)
    add("music4", beat, 0.5)
    add("music5", beat + chords(a_minor * 2, 2.0) * 0.3, 0.5)

    ring = np.concatenate([np.sin(2 * np.pi * 440 * time(1)) + np.sin(2 * np.pi * 480 * time(1)), np.zeros(2 * RATE)])
    add("ring0", np.tile(ring, 4), 0.3)
    beep = np.concatenate([np.sin(2 * np.pi * 1000 * time(0.15)), np.zeros(int(0.85 * RATE))])
    add("beep0", np.tile(beep, 6), 0.3)

    def keyboard(s: int, per_second: float, room: float) -> np.ndarray:
        sound = coloured(s, 0.7)
        sound = sound / sound.std() * room
        at = 0.0
        while True:
            at += noise.exponential(1 / per_second) * RATE + 600
            if int(at) + 900 >= len(sound):
                return sound
            for behind, loud in ((0, 1), (500, 0.5)):  # down and up
                click = np.diff(noise.standard_normal(351)) * np.exp(-np.arange(350) / 60)
                sound[int(at) + behind : int(at) + behind + 350] += click * loud * noise.uniform(0.4, 1)

    for i, (s, per_second, room) in enumerate([(4, 4, 0.002), (8, 6, 0.005), (15, 8, 0.01), (28, 6, 0.005), (10, 2, 0.02), (20, 10, 0.002)]):
        add(f"keys{i}", keyboard(s, per_second, room), 0.3)
    for i, s in enumerate((6, 18)):
        add(f"breath{i}", coloured(s, 0.5) * (np.sin(np.pi * time(s) / 2) ** 8 + 0.02), 0.05)
    return paths


def recorded(root: str) -> list[str]:
    folder = f"{root}/fsd/"
    with open(download(SOUNDS + "metadata/eval_clips_info_FSD50K.json", folder + "eval_info.json"), encoding="utf-8") as f:
        about = json.load(f)
    with open(download(SOUNDS + "labels/eval.csv", folder + "eval.csv"), encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    random.Random(20261228).shuffle(rows)
    paths, sources, used = [], [], set()
    for kind, number in WANTED.items():
        for row in rows:
            clip, labels = about[row["fname"]], set(row["labels"].split(","))
            words = " ".join([clip["title"], clip["description"], *clip["tags"]]).lower()
            free = "publicdomain/zero" in clip["license"] or "/licenses/by/" in clip["license"]
            if number == 0 or row["fname"] in used or kind not in labels or labels & (VOICES - ALLOWED.get(kind, set())) or not free or any(w in words for w in MAYBE_WORDS):
                continue
            sound = decode(download(f"{SOUNDS}clips/eval/{row['fname']}.wav", f"{folder}{row['fname']}.wav"))[: 28 * RATE]
            if len(sound) < RATE:
                continue
            paths.append(f"{root}/clips/noise/real_{kind.split('_')[0].lower()}_{row['fname']}.wav")
            save(paths[-1], sound * 32768 / 32767)  # the samples stay as they are
            sources.append([os.path.basename(paths[-1]), clip["uploader"], clip["license"], row["labels"], clip["title"]])
            used.add(row["fname"])
            number -= 1
    with open(f"{root}/clips/noise/SOURCES.tsv", "w", encoding="utf-8", newline="") as f:
        csv.writer(f, delimiter="\t").writerows(sources)
    return paths


def main(root: str) -> None:
    os.makedirs(f"{root}/lists", exist_ok=True)
    for name, paths in (("noise30", made_up(root)), ("sounds", recorded(root))):
        with open(f"{root}/lists/{name}.tsv", "w", encoding="utf-8") as f:
            f.writelines(f"{path}\t\n" for path in paths)
        length = sum(wave.open(path).getnframes() for path in paths) / RATE / 60
        print(f"{name}: {len(paths)} clips, {length:.1f} minutes")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(os.path.abspath(sys.argv[1]))
