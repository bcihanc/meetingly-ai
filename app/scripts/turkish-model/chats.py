#!/usr/bin/env python3
"""Turns the transcripts of recorded calls into files that model_tests.rs reads, to see what a report on a mere chat claims:

  python3 chats.py <folder with rec01__….csv> <new folder>

The calls are rec01 to rec06 of Real-TurnTurk (https://huggingface.co/datasets/tugrulbayrak/Real-TurnTurk). Of each one it
needs the file that ends with "__text.csv" and the one whose name begins with "rec01__L_p", which says who sits on the left:
that person is the user.
"""
import csv
import re
import sys
from pathlib import Path

source, target = map(Path, sys.argv[1:])
target.mkdir(parents=True, exist_ok=True)


def seconds(text):
    hours, minutes, rest = text.split(":")
    return int(hours) * 3600 + int(minutes) * 60 + float(rest)


for path in sorted(source.glob("*__text.csv")):
    call = path.name[:5]
    left = re.search(r"__L_(p\d+)", next(source.glob(call + "__L_*")).name)[1]
    turns, last = [], {}
    for row in sorted(csv.DictReader(path.open()), key=lambda row: seconds(row["start_time"])):
        who, text = "Y" if row["speaker"] == left else "0", " ".join(row["text"].split())
        begins, ends = seconds(row["start_time"]), seconds(row["end_time"])
        before = last.get(who)
        if not text:
            continue
        # The app writes a sentence when somebody stops: what follows within 0.4 s belongs to it.
        if before and begins - before["ends"] < 0.4 and len(before["text"]) + len(text) < 220 and not before["text"].endswith((".", "?")):
            before |= {"ends": ends, "text": before["text"] + " " + text}
        else:
            last[who] = {"who": who, "ends": ends, "text": text}
            turns.append(last[who])
    talk = "\n".join(f"{turn['who']}: {turn['text']}" for turn in turns)
    (target / f"{call}.txt").write_text(f"user: Deniz Kaya\npeople: -\nstart: 2026-12-20 15:00\n\n{talk}\n\n")
    print(call, len(turns), "sentences")
