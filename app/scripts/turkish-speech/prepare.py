#!/usr/bin/env python3
"""Makes the Turkish test clips of docs/turkish-speech.md.

  python3 prepare.py <folder>

Downloads read speech (FLEURS) and video calls (Real-TurnTurk), cuts them into clips and writes, always the same:
  clips/clean/<name>.wav        as recorded, WAV 16 kHz mono 16-bit
  clips/call/<name>.wav         the same with noise at 10 dB and Opus at 16 kbit/s. Every second clip has pink noise, the
                                others the murmur of six voices
  lists/<kind><number>.tsv      path<TAB>reference, for `--asr-bench` and asr_wer.py. The clean half comes first
Needs numpy and ffmpeg. The sentences with English words are spoken by macOS (`say -v Yelda`, into a file).
"""

import csv
import os
import random
import re
import subprocess
import sys
import tarfile
import urllib.request
import wave

import numpy as np

RATE = 16000
SEED = 20261227
FLEURS = "https://huggingface.co/datasets/google/fleurs/resolve/main/data/tr_tr/"
CALLS = "https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk/resolve/main/"
SIDES = {"rec01": ("L_p06", "R_p03"), "rec02": ("L_p04", "R_p06"), "rec03": ("L_p03", "R_p01"), "rec04": ("L_p01", "R_p02"), "rec05": ("L_p05", "R_p06"), "rec06": ("L_p04", "R_p01")}
FRAME = 320  # 20 ms


def download(url: str, path: str) -> str:
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        urllib.request.urlretrieve(url, path + ".part")
        os.rename(path + ".part", path)
    return path


def decode(source: str, data: bytes | None = None) -> np.ndarray:
    command = ["ffmpeg", "-v", "error", "-i", source, "-ar", str(RATE), "-ac", "1", "-f", "s16le", "-"]
    return np.frombuffer(subprocess.run(command, input=data, capture_output=True, check=True).stdout, np.int16).astype(np.float32) / 32768


def save(path: str, sound: np.ndarray) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes((np.clip(sound, -1, 1) * 32767).round().astype("<i2").tobytes())


def loudness(sound: np.ndarray, size: int) -> np.ndarray:
    n = len(sound) // size
    return np.sqrt((sound[: n * size].reshape(n, size) ** 2).mean(1))


def speech_level(sound: np.ndarray) -> float:
    rms = loudness(sound, FRAME)
    return np.sqrt((rms[rms > rms.max() * 0.05] ** 2).mean())


def pink(n: int, noise: np.random.Generator) -> np.ndarray:
    spectrum = np.fft.rfft(noise.standard_normal(n))
    k = np.arange(len(spectrum))
    k[0] = 1
    sound = np.fft.irfft(spectrum / np.sqrt(k), n)
    return (sound / sound.std()).astype(np.float32)


def like_a_call(sound: np.ndarray, noise: np.ndarray) -> np.ndarray:
    mixed = sound + (noise * (speech_level(sound) / 10 ** (10 / 20)))[: len(sound)]
    return through_opus(mixed / max(1, np.abs(mixed).max() / 0.98))


def through_opus(sound: np.ndarray) -> np.ndarray:
    """As a call sends it, at 16 kbit/s."""
    raw = (sound * 32767).astype("<i2").tobytes()
    command = ["ffmpeg", "-v", "error", "-f", "s16le", "-ar", str(RATE), "-ac", "1", "-i", "-", "-c:a", "libopus", "-b:a", "16k", "-application", "voip", "-f", "ogg", "-"]
    return decode("-", subprocess.run(command, input=raw, capture_output=True, check=True).stdout)[: len(sound)]


def seconds(time: str) -> float:
    h, m, s = time.split(":")
    return int(h) * 3600 + int(m) * 60 + float(s)


def dotted(text: str) -> str:
    """The references of the calls write a capital "İ" as "I" (Işte, Istanbul): puts the dot back, except in words with ı."""
    without = re.compile(r"I(ş[ıi]|s[ıi]|sl|sm|sp|sr|ss|rk|rm|rak|lı|zg|zd|hl)")
    return re.sub(r"\bI(?=[a-zçğıöşü])\w*", lambda m: m[0] if without.match(m[0]) else "İ" + m[0][1:], text)


def delay(sound: np.ndarray, rows: list[dict]) -> float:
    """The times in the transcripts are behind the sound, by the same time in all of a channel."""
    db = 20 * np.log10(loudness(sound, RATE // 10) + 1e-6)
    active = (db > np.percentile(db, 95) - 25).astype(float)
    n = len(active)
    said = np.zeros(n)
    for r in rows:
        said[int(seconds(r["start_time"]) * 10) : int(seconds(r["end_time"]) * 10) + 1] = 1
    return -max((np.corrcoef(active[max(0, k) : n + min(0, k)], said[max(0, -k) : n - max(0, k)])[0, 1], k) for k in range(-30, 31))[1] / 10


def cut_times(sound: np.ndarray, rows: list[dict]) -> list[tuple[str, int, int]]:
    """Where to cut one side of a call, from pause to pause: clips of 5 to 28 s with at least 7 words, in samples."""
    behind = delay(sound, rows)
    n = len(sound) // FRAME
    db = 20 * np.log10(loudness(sound, FRAME) + 1e-6)
    quiet = db < np.percentile(db, 95) - 28
    lines = [(seconds(r["start_time"]) - behind, seconds(r["end_time"]) - behind, r["text"].strip()) for r in rows]

    def pause(a: float, b: float) -> float | None:
        """The middle of the longest quiet stretch between a and b, when it is at least 0.4 s long."""
        best, run = (0, 0.0), 0
        for t in range(max(0, int(a * 50)), min(n, int(b * 50))):
            run = run + 1 if quiet[t] else 0
            if run > best[0]:
                best = (run, t - run / 2)
        return best[1] / 50 if best[0] >= 20 else None

    clips, i = [], 0
    while i < len(lines):
        if i and lines[i][0] - lines[i - 1][1] < 0.6:
            i += 1
            continue
        j = i
        while j + 1 < len(lines) and (lines[j + 1][0] - lines[j][1] < 0.6 or lines[j][1] - lines[i][0] < 5):
            j += 1
        text = " ".join(line[2] for line in lines[i : j + 1])
        a = pause(lines[i - 1][1] - 0.3, lines[i][0] + 0.5) if i else None
        b = pause(lines[j][1] - 0.5, (lines[j + 1][0] if j + 1 < len(lines) else lines[j][1] + 2) + 0.3)
        if a and b and 5 <= b - a <= 28 and len(text.split()) >= 7:
            clips.append((dotted(text), int(a * RATE), int(b * RATE)))
        i = j + 1
    return clips


def cut_call(sound: np.ndarray, rows: list[dict]) -> list[tuple[str, np.ndarray]]:
    return [(text, sound[a:b]) for text, a, b in cut_times(sound, rows)]


def main(root: str) -> None:
    order, noise = random.Random(SEED), np.random.default_rng(SEED)
    with open(download(FLEURS + "test.tsv", f"{root}/fleurs/test.tsv"), encoding="utf-8") as f:
        rows = [line.rstrip("\n").split("\t") for line in f]
    # One recording of each sentence.
    by_sentence: dict[str, list] = {}
    for r in rows:
        by_sentence.setdefault(r[0], []).append(r)
    sentences = sorted(by_sentence)
    order.shuffle(sentences)
    chosen = [order.choice(sorted(by_sentence[s], key=lambda r: r[1])) for s in sentences]
    wanted, recordings = {r[1] for r in chosen}, {}
    with tarfile.open(download(FLEURS + "audio/test.tar.gz", f"{root}/fleurs/test.tar.gz")) as tar:
        for member in tar:
            if os.path.basename(member.name) in wanted:
                recordings[os.path.basename(member.name)] = decode("-", tar.extractfile(member).read())
    read, others = chosen[:250], [recordings[r[1]] for r in chosen[250:]]

    def murmur(n: int) -> np.ndarray:
        sound = np.zeros(n, np.float32)
        for _ in range(6):
            voice = np.concatenate([others[i] for i in order.sample(range(len(others)), 4)])
            voice = np.resize(np.roll(voice, order.randrange(len(voice))), n)
            sound += voice / voice.std()
        return sound / sound.std()

    lists: dict[str, list] = {"fleurs": [], "dialog": [], "english": []}

    def add(kind: str, name: str, sound: np.ndarray, text: str, number: int) -> None:
        save(f"{root}/clips/clean/{name}.wav", sound)
        save(f"{root}/clips/call/{name}.wav", like_a_call(sound, pink(len(sound), noise) if number % 2 == 0 else murmur(len(sound))))
        lists[kind].append((name, text))

    for k, r in enumerate(read):
        add("fleurs", f"fleurs{k:03d}", recordings[r[1]], r[2].replace("\u200b", ""), k)

    talk = []
    for call, sides in SIDES.items():
        with open(download(f"{CALLS}{call}/{call}__text.csv", f"{root}/turnturk/{call}__text.csv"), encoding="utf-8") as f:
            transcript = list(csv.DictReader(f))
        for side in sides:
            person = side[-3:]
            sound = decode(download(f"{CALLS}{call}/{call}__{side}.webm", f"{root}/turnturk/{call}__{side}.webm"))
            talk += [(person, *clip) for clip in cut_call(sound, [r for r in transcript if r["speaker"] == person])]
    order.shuffle(talk)
    taken: dict[str, int] = {}
    k = 0
    for person, text, sound in talk:
        if taken.get(person, 0) < 30:  # nobody counts for more than 30 clips
            taken[person] = taken.get(person, 0) + 1
            add("dialog", f"dialog{k:03d}", sound, text, k)
            k += 1

    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "english.txt"), encoding="utf-8") as f:
        for k, line in enumerate(filter(None, map(str.strip, f))):
            spoken = f"{root}/clips/spoken.aiff"
            subprocess.run(["say", "-v", "Yelda", "-o", spoken, line], check=True)
            add("english", f"english{k:02d}", decode(spoken), line, k)
            os.remove(spoken)

    os.makedirs(f"{root}/lists", exist_ok=True)
    for kind, clips in lists.items():
        for size in sorted({min(60, len(clips)), len(clips)}):
            with open(f"{root}/lists/{kind}{size}.tsv", "w", encoding="utf-8") as f:
                f.writelines(f"{root}/clips/{condition}/{name}.wav\t{text}\n" for condition in ("clean", "call") for name, text in clips[:size])
        print(f"{kind}: {len(clips)} clips")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(os.path.abspath(sys.argv[1]))
