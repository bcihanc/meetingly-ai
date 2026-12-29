#!/usr/bin/env python3
"""Counts what src-tauri/src/model_tests.rs has left in a folder (docs/turkish-model.md).

  python3 score.py <folder> [--show]      --show prints every text, to be read by somebody

It goes by words. What a decision or a task has to say stands at the end of each meeting's file: "bursa" or "%90/yüzde
doksan", and with "&" both. So it counts what is found and where it leads to. Whatever it cannot match is printed, because
only a reader can tell whether that is invented or said in other words.
"""
import json
import re
import statistics
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).parent
PROMISES = ("decisions", "actionItems", "nextSteps")
LISTS = ("keyPoints",) + PROMISES + ("followUpQuestions", "topics")
# So many rows beside a marked one still count as the right place: the sentence before or after it.
NEAR = 3
ENGLISH = re.compile(r"\b(the|and|with|will|for|meeting|decision|action|items?|overview|summary|next steps?|needs?|should|about|report|key points?|follow-up|deadline|their|immediate(ly)?|already|available|however|currently)\b", re.I)
# Letters that no Turkish or English word has: some models slip into another language for a word.
FOREIGN = re.compile(r"[\u0370-\u1eff\u3000-\ud7ff\uf900-\uffefəƏ]")
DATA_WORDS = re.compile(r"\b(You|Them|Unknown|Speaker \d+)\b")
THINKING = re.compile(r"</?think|^(okay|let me|we need|the user|kullanıcı .{0,40}istiyor)", re.I)
OPEN = re.compile(r"(karar(a|laştır)?\w* (bağlanma|verilme|alınma)|kararlaştırılma|açık (kal|bırak)|belirlenme(di|miş)|kesinleşme(di|yecek|miş)|netleşme(di|den)|netleşene|rakam yazılma|haftaya bırak|henüz|(ayrı|haftaya|sonra) (görüşül|değerlendir|konuşul|ele alın))", re.I)
LEFT_MARK = re.compile(r"[\[【]\s*\d|\bsatır \d", re.I)


def fold(text):
    return text.replace("İ", "i").replace("I", "i").lower().replace("ı", "i").replace("’", "'").replace("\u0307", "")


def says(text, words):
    text = fold(text)
    return all(any(fold(word.strip()) in text for word in group.split("/")) for group in words.split("&"))


def truth(name, folder=HERE):
    path = folder / f"{name}.txt"
    if not path.exists():
        return None
    parts = path.read_text().split("\n\n", 2)
    rows, facts = {}, {"decision": [], "task": [], "never": [], "rows": parts[1].splitlines()}
    for i, row in enumerate(facts["rows"]):
        for mark in re.findall(r"\{([^}]*)\}", row.split(": ")[0]):
            rows.setdefault(mark, []).append(i)
    for line in parts[2].splitlines() if len(parts) > 2 else []:
        if not line.strip():
            continue
        head, say, words = [x.strip() for x in line.replace(": ", "|", 1).split("|")][:3]
        kind, mark, *owner = head.split(" ")
        fact = {"id": mark, "say": say, "words": words, "owner": " ".join(owner), "rows": rows.get(mark, [])}
        if kind == "never":
            fact["in"] = line.split("|")[-1].strip().split(",")
        facts[kind].append(fact)
    return facts


def half(numbers):
    return f"{statistics.median(numbers):.0f} (at most {max(numbers):.0f})" if numbers else "-"


def points(report, section):
    texts = report.get(section) or []
    proofs = (report.get("evidence") or {}).get(section) or [None] * len(texts)
    return list(zip(texts, proofs))


def reports(folder, show):
    total, seconds, by_name = Counter(), [], {}
    for path in sorted(folder.glob("report-*.json")):
        name, run = path.stem[len("report-"):].rsplit("-", 1)
        got = json.loads(path.read_text())
        report, facts = got["meeting"].get("summary"), truth(name)
        n = Counter(reports=1)
        seconds.append(got["seconds"])
        if not report:
            n["no report"] += 1
            print(f"-- {name} {run}: NO REPORT: {got['error']}")
            total += n
            continue
        notes = []
        for section in LISTS:
            for text, proof in points(report, section):
                n["points"] += 1
                n["points without a source"] += proof is None
                if section in PROMISES:
                    n["promises"] += 1
                    n["promises without a source"] += proof is None
                    n["question marks"] += bool(proof and proof["unsure"])
                    if proof and proof["unsure"]:
                        notes.append(f"? {section}: {text}")
        for text in [report["title"], report["overview"]] + [t for s in LISTS for t, _ in points(report, s)]:
            said = re.sub(r"^[^:]{0,40}:", "", text)
            for what, rule in (("English words", ENGLISH), ("texts with letters of another language", FOREIGN), ("texts with You, Them or Speaker 2", DATA_WORDS), ("thinking", THINKING), ("marks left in a text", LEFT_MARK)):
                if rule.search(said):
                    n[what] += 1
                    notes.append(f"{what}: {text}")
        if facts:
            used = set()
            for kind, sections in (("decision", ("decisions",)), ("task", ("actionItems",))):
                for fact in facts[kind]:
                    n[f"{kind}s to find"] += 1
                    found = [(s, i, t, p) for s in sections for i, (t, p) in enumerate(points(report, s)) if says(t, fact["words"])]
                    if not found:
                        other = [s for s in LISTS if s not in sections and any(says(t, fact["words"]) for t, _ in points(report, s))]
                        n[f"{kind}s missed"] += 1
                        notes.append(f"missed {fact['id']} {fact['say']}" + (f" (in {', '.join(other)})" if other else ""))
                        continue
                    n[f"{kind}s found"] += 1
                    used |= {(s, i) for s, i, _, _ in found}
                    # Of several that have the words, the one with the right owner and the right place.
                    # Whoever sums up at the end says it again.
                    said = lambda seg: says(" ".join(facts["rows"][max(0, seg - 1) : seg + 2]), fact["words"])
                    right = lambda p: bool(p) and any(said(place["seg"]) or abs(place["seg"] - row) <= NEAR for place in p["places"] for row in fact["rows"])
                    owner_of = lambda i: (report.get("owners") or [None] * 99)[i] or "-"
                    owned = lambda f: kind != "task" or fold(owner_of(f[1])).startswith(fold(fact["owner"]))
                    s, i, text, proof = max(found, key=lambda f: (owned(f), right(f[3])))
                    if proof:
                        n["places looked at"] += 1
                        n["places right"] += right(proof)
                        n["question marks on found points"] += proof["unsure"]
                        if not right(proof):
                            notes.append(f"place: {text} -> rows {[p['seg'] for p in proof['places']]}, said in {fact['rows']}")
                    if kind == "task":
                        n["owners right"] += owned((s, i))
                        if not owned((s, i)):
                            notes.append(f"owner: {text} -> {owner_of(i)}, not {fact['owner']}")
            for text, _ in points(report, "decisions"):
                n["decisions that leave something open"] += bool(OPEN.search(text.split(";")[0]))
            for section in ("decisions", "actionItems"):
                for i, (text, _) in enumerate(points(report, section)):
                    if (section, i) not in used:
                        n[f"{section} that match nothing"] += 1
                        notes.append(f"unmatched {section}: {text}")
            for fact in facts["never"]:
                sections = LISTS if "all" in fact["in"] else fact["in"]
                for text in [t for s in sections for t, _ in points(report, s) if says(t, fact["words"])]:
                    n["claims to look at"] += 1
                    notes.append(f"claim {fact['id']} ({fact['say']}): {text}")
        else:
            for section in PROMISES:
                for text, _ in points(report, section):
                    n[f"{section} in a chat"] += 1
                    notes.append(f"{section} in a chat: {text}")
        print(f"-- {name} {run}: {got['seconds']:.0f} s, " + ", ".join(f"{len(report[s])} {s}" for s in LISTS))
        print("\n".join("   " + note for note in notes))
        if show:
            print(f"   TITLE {report['title']}\n   OVERVIEW {report['overview']}")
            for s in LISTS:
                for text, proof in points(report, s):
                    print(f"   {s}: {text}  {[p['seg'] for p in proof['places']] if proof else 'no source'}")
        by_name.setdefault(name, Counter()).update(n)
        total += n
    if total:
        print("\nREPORTS  seconds: half in", half(seconds))
        for key, value in total.items():
            print(f"  {key}: {value}   " + "  ".join(f"{name} {c[key]}" for name, c in by_name.items()))


def mails(folder, show):
    n, seconds, words = Counter(), [], []
    for path in sorted(folder.glob("mail-*.json")):
        got = json.loads(path.read_text())
        body, user, notes = got["body"], got["user"], []
        n["mails"] += 1
        seconds.append(got["seconds"])
        if got["error"]:
            n["failed"] += 1
            print(f"-- {path.stem}: {got['error']}")
            continue
        words.append(len(body.split()))
        report = got["summary"]
        source = " ".join([report["title"], report["overview"]] + [t for s in PROMISES for t, _ in points(report, s)])
        # A number that the report does not have.
        numbers = {x for x in re.findall(r"\d+", body) if x not in re.findall(r"\d+", source)}
        for what, bad in (
            ("over 180 words", len(body.split()) > 180),
            ("no subject of its own", got["subject"] == report["title"]),
            ("a placeholder", re.search(r"\[[^\]]*\]|\bXX+\b|<[^>]+>", body)),
            ("not signed once", body.count(user.split()[0]) != 1 or not body.rstrip().endswith(user)),
            ("a number that the report does not have", numbers),
            ("markdown", "**" in body or re.search(r"^#", body, re.M)),
            ("English words", ENGLISH.search(body)),
            ("letters of another language", FOREIGN.search(got["subject"] + body)),
            ("sen", re.search(r"\b(sana|seni|senin|yapar mısın|gönderir misin)\b", body, re.I)),
            ("words of the app", re.search(r"\b(You|Them|Speaker \d|Konuşmacı \d|SUBJECT|MAIL)\b", body)),
        ):
            if bad:
                n[what] += 1
                notes.append(what + (f" {sorted(numbers)}" if what.startswith("a number") else ""))
        print(f"-- {path.stem}: {got['seconds']:.0f} s, {len(body.split())} words  {'; '.join(notes)}")
        if show:
            print(f"   {got['subject']}\n" + "\n".join("   " + line for line in body.splitlines()))
    if n:
        print("\nMAILS  seconds: half in", half(seconds), " words: half", half(words))
        print("\n".join(f"  {key}: {value}" for key, value in n.items()))


def questions(folder, show):
    n, seconds = Counter(), []
    for path in sorted(folder.glob("question-*.json")):
        got = json.loads(path.read_text())
        q = got["question"]
        for i, answer in enumerate(got["answers"]):
            n["questions"] += 1
            seconds.append(answer["seconds"])
            wanted = q["words"] if i == 0 else q["thenWords"]
            if answer["error"]:
                n["failed"] += 1
                print(f"-- {path.stem}: {answer['error']}")
                continue
            text, sources = answer["answer"]["text"], answer["answer"]["sources"]
            ok = all(any(fold(word) in fold(text) for word in group) for group in wanted)
            n["with the answer"] += ok
            of = [s["meetingId"] for s in sources]
            n["with sources"] += bool(sources)
            n["sources"] += len(sources)
            n["sources of another meeting"] += sum(m != q.get("from") for m in of)
            n["words of the app"] += bool(re.search(r"\b(You|Them|Speaker \d|PASSAGES|MEETINGS|passage)\b", text))
            n["English words"] += bool(ENGLISH.search(text))
            n["letters of another language"] += bool(FOREIGN.search(text))
            print(f"-- {path.stem} {'ok ' if ok else 'LOOK'} {answer['seconds']:.0f} s, {len(sources)} sources {sorted(set(of))}: {answer['ask']}")
            if show or not ok:
                print("\n".join("   " + line for line in text.splitlines()))
    if n:
        print("\nQUESTIONS  seconds: half in", half(seconds))
        print("\n".join(f"  {key}: {value}" for key, value in n.items()))


def suggestions(folder, show):
    n, seconds = Counter(), []
    for path in sorted(folder.glob("suggestions-*.json")):
        for i, got in enumerate(json.loads(path.read_text())):
            state = got["state"]
            n["requests"] += 1
            seconds.append(got["seconds"])
            n["failed"] += "error" in state
            for item in state["items"]:
                n["questions"] += 1
                n["over 14 words"] += len(item["text"].split()) > 14
                n["without a question mark"] += not item["text"].endswith("?")
                n["English words"] += bool(ENGLISH.search(item["text"]))
                n["letters of another language"] += bool(FOREIGN.search(item["text"]))
                n["coaching"] += bool(re.search(r"nasıl (anlat|açıkla|söyle|ifade)|ne (demeli|söylemeli)|bahsetmeli", item["text"]))
            if show or "error" in state:
                print(f"-- {path.stem} {i + 1}/8, {got['seconds']:.0f} s: {state.get('error', state['topic'])}")
                print("   heard: " + " / ".join(got["heard"]))
                print("\n".join("   - " + item["text"] for item in state["items"]))
    if n:
        print("\nSUGGESTIONS  seconds: half in", half(seconds))
        print("\n".join(f"  {key}: {value}" for key, value in n.items()))


def practice(folder, show):
    n, seconds = Counter(), []
    for path in sorted(folder.glob("practice-*.json")):
        got = json.loads(path.read_text())
        n["practices"] += 1
        for q in got["questions"]:
            n["questions"] += 1
            seconds.append(q["seconds"])
            text = q["question"] or ""
            n["no question"] += not text
            n["more than one"] += text.count("?") > 1
            n["over 40 words"] += len(text.split()) > 40
            n["changed by the app"] += text != q["reply"].strip()
            if show:
                print(f"-- {path.stem}, {q['seconds']:.0f} s: {q['reply']}")
            n["letters of another language"] += bool(FOREIGN.search(text))
        feedback = got["feedback"]
        n["without feedback"] += not feedback
        if feedback:
            better = [a["better"] for a in feedback["answers"]]
            n["feedback with letters of another language"] += bool(FOREIGN.search(json.dumps(feedback, ensure_ascii=False)))
            n["feedback with every part"] += bool(feedback["worked"] and feedback["improve"] and all(better))
            if show:
                print(f"-- {path.stem}, {got['seconds']:.0f} s\n" + "\n".join(f"   {key}: {feedback[key]}" for key in ("worked", "improve")) + "\n" + "\n".join("   better: " + b for b in better))
    if n:
        print("\nPRACTICE  seconds of a question: half in", half(seconds))
        print("\n".join(f"  {key}: {value}" for key, value in n.items()))


if __name__ == "__main__":
    where, shown = Path(sys.argv[1]), "--show" in sys.argv
    for part in (reports, mails, questions, suggestions, practice):
        part(where, shown)
