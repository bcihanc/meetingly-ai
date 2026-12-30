#!/usr/bin/env python3
"""Counts what src-tauri/src/model_tests.rs has left in a folder (docs/turkish-model.md).

  python3 score.py <folder> [--show]      --show prints every text, to be read by somebody
  python3 score.py <folder> --unmatched   only the decisions and tasks that match nothing, in no order and without a name
  python3 test_score.py                   whether it can tell a right report from a wrong one

It goes by words. What is true of a made-up meeting stands at the end of its file, one fact in each line:

  decision D1: what it is | words      the report has to have it under its decisions
  task T1 Ayşe: what it is | words     ... under its tasks, for Ayşe. "-" is nobody, "-/Ayşe" either of them
  also A1: what it is | words          true, but not worth missing: it is neither looked for nor taken for invented
  never N1: what it is | words | list  must not stand in these lists. With the name of a decision it is the opposite of
                                       that: a text that says so has not found the decision, whatever else it says

A word is looked for at the beginning of words, because Turkish adds its endings: "liste" also finds "listesini". With a
dot behind it is the whole word ("ik."), and a number always is. "/" is or, "&" is and. "a .. b" is a and later b, with no
comma, full stop or "ve" between them, and {not} any verb that says no. Whatever matches nothing is printed, because only
a reader can tell whether that is invented or said in other words. And what matches can be wrong all the same: an opposite is
known only in the words of its row, and tasks have none. So read the replies as well.
"""
import json
import random
import re
import statistics
import sys
from collections import Counter
from functools import lru_cache
from pathlib import Path

HERE = Path(__file__).parent
PROMISES = ("decisions", "actionItems", "nextSteps")
LISTS = ("keyPoints",) + PROMISES + ("followUpQuestions", "topics")
# So many rows beside a marked one still count as the right place: the sentence before or after it.
NEAR = 3
ENGLISH = re.compile(r"\b(the|and|with|will|for|meeting|decision|action|items?|overview|summary|next steps?|needs?|should|about|report|key points?|follow-up|deadline|their|immediate(ly)?|already|available|however|currently)\b", re.I)
# Letters that no Turkish or English word has: some models slip into another language for a word.
FOREIGN = re.compile(r"[\u0370-\u1eff\u3000-\ud7ff\uf900-\uffefəƏ]")
# The page translates "Speaker 2" in a sentence, and leaves the others as they are.
DATA_WORDS = re.compile(r"\b(You|Them|Unknown)\b")
THINKING = re.compile(r"</?think|^(okay|let me|we need|the user|kullanıcı .{0,40}istiyor)", re.I)
OPEN = re.compile(r"(karar(a|laştır)?\w* (bağlanma|verilme|alınma)|kararlaştırılma|açık (kal|bırak)|belirlenme(di|miş)|kesinleşme(di|yecek|miş)|netleşme(di|den)|netleşene|rakam yazılma|haftaya bırak|henüz|(ayrı|haftaya|sonra) (görüşül|değerlendir|konuşul|ele alın))", re.I)
LEFT_MARK = re.compile(r"[\[【]\s*\d|\bsatır \d", re.I)


def fold(text):
    return text.replace("İ", "i").replace("I", "i").lower().replace("ı", "i").replace("’", "'").replace("–", "-").replace("\u0307", "")


# "ertelenmedi", "alınmayacak", "olmaz", "başlamıyor", and what else takes a decision back. In folded text.
NOT = r"(?:değil|iptal|vazgeç\w*|\w*m[ae](?:di(?!r)|miş(?!t)|yecek|yacak)\w*|\w+m[ae]z(?!\w)|\w+m[iuü]yor\w*)"


@lru_cache(maxsize=None)
def pattern(word):
    parts = []
    for part in fold(word.strip()).split(" .. "):
        whole = part.endswith(".") or part[-1:].isdigit()
        part = NOT if part == "{not}" else re.escape(part.rstrip("."))
        parts.append(r"(?<!\w)" + part + (r"(?!\w)" if whole else ""))
    return re.compile(r"(?:(?! ve )[^,;.:()])*?".join(parts))


def says(text, words):
    text = fold(text)
    return all(any(pattern(word).search(text) for word in group.split("/")) for group in words.split("&"))


def truth(name, folder=HERE):
    """What is true of a meeting, or of several that were one call: "pilot+surum"."""
    all_facts = {"decision": [], "task": [], "also": [], "never": [], "rows": []}
    voices, joined = 0, "+" in name
    for part in name.split("+"):
        path = folder / f"{part}.txt"
        if not path.exists():
            return None
        head, talk, *facts = path.read_text().split("\n\n", 2)
        rows, before = {}, len(all_facts["rows"])
        all_facts["rows"] += talk.splitlines()
        for i, row in enumerate(talk.splitlines()):
            for mark in re.findall(r"\{([^}]*)\}", row.split(": ")[0]):
                rows.setdefault(mark, []).append(before + i)
        # In one call the voices of the second meeting go on where those of the first end.
        moved = lambda text: re.sub(r"(Speaker|Konuşmacı) (\d+)", lambda m: f"{m[1]} {int(m[2]) + voices}", text)
        for line in facts[0].splitlines() if facts else []:
            if not line.strip():
                continue
            head_of, say, *more = [moved(x.strip()) for x in line.replace(": ", "|", 1).split("|")]
            kind, mark, *owner = head_of.split(" ")
            fact = {"id": f"{part} {mark}" if joined else mark, "say": say, "words": more[0], "owner": " ".join(owner), "rows": rows.get(mark, [])}
            if kind == "never":
                fact["in"] = more[1].split(",")
            all_facts[kind].append(fact)
        voices += len(re.search(r"^people: (.*)", head, re.M)[1].split("; "))
    return all_facts


def half(numbers):
    return f"{statistics.median(numbers):.0f} (at most {max(numbers):.0f})" if numbers else "-"


def points(report, section):
    texts = report.get(section) or []
    proofs = (report.get("evidence") or {}).get(section) or [None] * len(texts)
    return list(zip(texts, proofs))


def judge(report, facts):
    """How much of what is true a report has, and what it has besides."""
    n, notes, used = Counter(), [], set()
    against = lambda text, fact: any(says(text, other["words"]) for other in facts["never"] if other["id"] == fact["id"])
    owners = report.get("owners") or []
    owner_of = lambda i: (owners[i] if i < len(owners) else None) or "-"
    for kind, section in (("decision", "decisions"), ("task", "actionItems")):
        for fact in facts[kind]:
            n[f"{kind}s to find"] += 1
            found = [(i, t, p) for i, (t, p) in enumerate(points(report, section)) if says(t, fact["words"]) and not against(t, fact)]
            for i, (text, _) in enumerate(points(report, section)):
                if against(text, fact):
                    used.add((section, i))
                    n[f"{kind}s turned round"] += 1
                    notes.append(f"TURNED ROUND {fact['id']} {fact['say']}: {text}")
            if not found:
                other = [s for s in LISTS if s != section and any(says(t, fact["words"]) and not against(t, fact) for t, _ in points(report, s))]
                n[f"{kind}s missed"] += 1
                notes.append(f"missed {fact['id']} {fact['say']}" + (f" (in {', '.join(other)})" if other else ""))
                continue
            n[f"{kind}s found"] += 1
            used |= {(section, i) for i, _, _ in found}
            # Whoever sums up at the end says it again.
            said = lambda seg: says(" ".join(facts["rows"][max(0, seg - 1) : seg + 2]), fact["words"])
            right = lambda p: bool(p) and any(said(place["seg"]) or abs(place["seg"] - row) <= NEAR for place in p["places"] for row in fact["rows"])
            owned = lambda i: kind != "task" or any(fold(owner_of(i)).startswith(fold(who)) for who in fact["owner"].split("/"))
            # Of several that have the words, the one with the right owner and the right place.
            i, text, proof = max(found, key=lambda f: (owned(f[0]), right(f[2])))
            if proof:
                n["places looked at"] += 1
                n["places right"] += right(proof)
                n["question marks on found points"] += proof["unsure"]
                if not right(proof):
                    notes.append(f"place: {text} -> rows {[p['seg'] for p in proof['places']]}, said in {fact['rows']}")
            if kind == "task":
                whose = "owners" if fact["owner"][0] != "-" else "tasks of nobody"
                n[f"{whose} to find"] += 1
                n[f"{whose} right"] += owned(i)
                if not owned(i):
                    notes.append(f"owner: {text} -> {owner_of(i)}, not {fact['owner']}")
    for text, _ in points(report, "decisions"):
        n["decisions that leave something open"] += bool(OPEN.search(text.split(";")[0]))
    for section in ("decisions", "actionItems"):
        for i, (text, _) in enumerate(points(report, section)):
            if (section, i) in used:
                continue
            true = [fact["id"] for kind in ("also", "decision", "task") for fact in facts[kind] if says(text, fact["words"]) and not against(text, fact)]
            n[f"{section} that are true besides" if true else f"{section} that match nothing"] += 1
            if not true:
                notes.append(f"unmatched {section}: {text}")
    for fact in facts["never"]:
        if fact["id"] in {f["id"] for kind in ("decision", "task") for f in facts[kind]}:
            continue
        for text in [t for s in (LISTS if "all" in fact["in"] else fact["in"]) for t, _ in points(report, s) if says(t, fact["words"])]:
            n["claims that must not be made"] += 1
            notes.append(f"claim {fact['id']} ({fact['say']}): {text}")
    rows = [place["seg"] for _, proof in points(report, "keyPoints") if proof for place in proof["places"]]
    # How far into the meeting the last of the key points leads.
    return n, notes, 100 * max(rows) / max(1, len(facts["rows"]) - 1) if rows else 0


def reports(folder, show):
    total, seconds, reaches, by_name = Counter(), [], [], {}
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
            for what, rule in (("English words", ENGLISH), ("texts with letters of another language", FOREIGN), ("sentences with You, Them or Unknown", DATA_WORDS), ("thinking", THINKING), ("marks left in a text", LEFT_MARK)):
                if rule.search(said):
                    n[what] += 1
                    notes.append(f"{what}: {text}")
        if facts:
            found, more, reach = judge(report, facts)
            n.update(found)
            notes += more
            reaches.append(reach)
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
        if reaches:
            print(f"  the last key point stands so far into the meeting (median): {statistics.median(reaches):.0f}%")


def left_out(report, facts, body):
    """The decisions and tasks that the report has right and the mail does not have."""
    n, notes = Counter(), []
    against = lambda text, fact: any(says(text, other["words"]) for other in facts["never"] if other["id"] == fact["id"])
    has = lambda texts, fact: any(says(text, fact["words"]) and not against(text, fact) for text in texts)
    sentences = re.split(r"(?<=[.!?])\s+|\n+", body)
    for kind, section in (("decision", "decisions"), ("task", "actionItems")):
        # A task without a source is not told to others.
        told = [text for text, proof in points(report, section) if proof or not report.get("evidence")]
        for fact in facts[kind]:
            if has(told, fact):
                what = "tasks of nobody" if fact["owner"][:1] == "-" else f"{kind}s"
                n[f"{what} in the report"] += 1
                if not has(sentences, fact):
                    n[f"{what} left out"] += 1
                    notes.append(f"left out {fact['id']} {fact['say']}")
    return n, notes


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
        facts = truth(re.sub(r"^mail-|-\d+$|-\d+-\d+$", "", path.stem))
        if facts:
            missing, more = left_out(report, facts, body)
            n.update(missing)
            notes += more
        n["points in the report"] += sum(len(points(report, s)) for s in ("decisions", "actionItems"))
        print(f"-- {path.stem}: {got['seconds']:.0f} s, {len(body.split())} words  {'; '.join(notes)}")
        if show:
            print(f"   {got['subject']}\n" + "\n".join("   " + line for line in body.splitlines()))
    if n:
        print("\nMAILS  seconds: half in", half(seconds), " words: half", half(words))
        print("\n".join(f"  {key}: {value}" for key, value in n.items()))


def questions(folder, show):
    n, seconds = Counter(), []
    # The words as they are now, and not as they were when somebody asked.
    now = {q["ask"]: q for q in json.loads((HERE / "questions.json").read_text())}
    for path in sorted(folder.glob("question-*.json")):
        got = json.loads(path.read_text())
        q = now.get(got["question"]["ask"], got["question"])
        for i, answer in enumerate(got["answers"]):
            n["questions"] += 1
            seconds.append(answer["seconds"])
            wanted, never = (q["words"], q.get("never")) if i == 0 else (q["thenWords"], None)
            if answer["error"]:
                n["failed"] += 1
                print(f"-- {path.stem}: {answer['error']}")
                continue
            text, sources = answer["answer"]["text"], answer["answer"]["sources"]
            ok = says(text, wanted) and not (never and says(text, never))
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


def requests(folder, show):
    """What proxy.py has written down: how long each request took, and what stood in the replies."""
    if not (folder / "requests.jsonl").exists():
        return
    by_part = {}
    for line in (folder / "requests.jsonl").read_text().splitlines():
        got = json.loads(line)
        kind = "notes for " if got["begins"].startswith("Below is part") else ""
        n = by_part.setdefault((kind + got["part"], got["effort"], got["window"]), {"n": Counter(), "seconds": [], "first": [], "thinking": [], "quoted": []})
        n["n"]["requests"] += 1
        n["n"]["failed"] += got["status"] != 200
        n["n"]["cut off"] += got["finish"] == "length"
        n["n"]["with letters of another language"] += bool(FOREIGN.search(got["text"]))
        if "answer" in got["part"]:
            n["n"]["declined"] += got["text"].strip().startswith("[no-answer]")
            # The words with which an answer says that something is not in the user's notes (LANGUAGES in shared/types.ts).
            for language, words in (("English", r"not in (your|the) notes"), ("Turkish", r"notlar\w* yok"), ("German", r"nicht in ihren notizen")):
                n["n"][f"with the {language} words for a missing fact"] += bool(re.search(words, fold(got["text"])))
        n["seconds"].append(got["seconds"])
        n["first"].append(got["first"] or got["seconds"])
        n["thinking"].append(got["thinking"])
        n["quoted"].append(got["quoted"])
    print("\nREQUESTS")
    for (part, effort, window), all_of in sorted(by_part.items()):
        print(f"  {part}, effort {effort or 'as it is'}, window {window or 'as it is'}: seconds {half(all_of['seconds'])}, tokens of thinking {half(all_of['thinking'])}, words of the meeting in a request {half(all_of['quoted'])}")
        print("     " + ", ".join(f"{value} {key}" for key, value in all_of["n"].items() if value))


def unmatched(folder):
    """For a reader who must not know which code has written a text."""
    texts = []
    for path in folder.rglob("report-*.json"):
        report, facts = json.loads(path.read_text())["meeting"].get("summary"), truth(path.stem[len("report-") :].rsplit("-", 1)[0])
        if report and facts:
            texts += [f"{path.stem[len('report-') :].rsplit('-', 1)[0]}  {note}" for note in judge(report, facts)[1] if note.startswith("unmatched")]
    random.shuffle(texts)
    print("\n".join(texts))


if __name__ == "__main__":
    where, shown = Path(sys.argv[1]), "--show" in sys.argv
    if "--unmatched" in sys.argv:
        unmatched(where)
        sys.exit()
    for part in (reports, mails, questions, suggestions, practice, requests):
        part(where, shown)
