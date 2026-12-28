#!/usr/bin/env python3
"""Word error rate (WER) of Turkish transcripts written by `--asr-bench` (src-tauri/src/asr_bench.rs).

  python3 scripts/asr_wer.py <results.jsonl> <list.tsv> [<other results.jsonl>]
  python3 scripts/asr_wer.py --test

Prints the WER of `live` and `refined` with a 95% interval (bootstrap over clips) and how long the second pass took.
With a second results file it also prints the difference between the two second passes, clip by clip; when that
interval includes 0, the measurement cannot tell the two models apart. Files with the same name in different folders
are one clip in several conditions and are drawn together.

What is no recognition error is not counted as one: capitals, punctuation, apostrophes, circumflexes, digits or
words for a number, "yurt dışı" or "yurtdışı", and sounds of hesitation.
"""

import json
import os
import random
import re
import sys
import unicodedata
import unittest

DIGITS = ["", "bir", "iki", "üç", "dört", "beş", "altı", "yedi", "sekiz", "dokuz"]
TENS = ["", "on", "yirmi", "otuz", "kırk", "elli", "altmış", "yetmiş", "seksen", "doksan"]
SCALES = ["", "bin", "milyon", "milyar", "trilyon"]
ORDINAL_ENDINGS = {
    "sıfır": "ıncı", "bir": "inci", "iki": "nci", "üç": "üncü", "dört": "üncü", "beş": "inci", "altı": "ncı",
    "yedi": "nci", "sekiz": "inci", "dokuz": "uncu", "on": "uncu", "yirmi": "nci", "otuz": "uncu", "kırk": "ıncı",
    "elli": "nci", "altmış": "ıncı", "yetmiş": "inci", "seksen": "inci", "doksan": "ıncı", "yüz": "üncü",
    "bin": "inci", "milyon": "uncu", "milyar": "ıncı", "trilyon": "uncu",
}  # fmt: skip
UNITS = {"km": "kilometre", "m": "metre", "cm": "santimetre", "mm": "milimetre", "kg": "kilogram", "gb": "gigabayt", "mb": "megabayt", "tl": "lira"}
SIGNS = {"$": "dolar", "€": "avro", "₺": "lira", "&": "ve"}
HESITATION = re.compile(r"(e{2,}|ı{2,}|a{3,}|ı?h+[ıi]?m+|m{2,}|hı+|hı+hı+)")
VOWELS = "aeıioöuü"


def number_words(n: int) -> str:
    """2026 -> iki bin yirmi altı"""
    if n == 0:
        return "sıfır"
    if n >= 1000 ** len(SCALES):
        return " ".join(number_words(int(d)) for d in str(n))
    out: list[str] = []
    for scale in reversed(range(len(SCALES))):
        part = n // 1000**scale % 1000
        hundreds, rest = divmod(part, 100)
        words = [DIGITS[hundreds] if hundreds > 1 else "", "yüz" if hundreds else "", TENS[rest // 10], DIGITS[rest % 10]]
        if part and not (scale == 1 and part == 1):  # "bin", not "bir bin"
            out += words
        if part:
            out.append(SCALES[scale])
    return " ".join(w for w in out if w)


def with_ending(words: str, ending: str) -> str:
    """The ending belongs to the last word, and "dört" softens before a vowel: 4'ü -> dördü."""
    if ending and words.endswith("dört") and ending[0] in VOWELS:
        words = words[:-1] + "d"
    return words + ending


def spell_numbers(text: str) -> str:
    """Digits as they are said. Takes text in small letters, without apostrophes."""
    text = re.sub(r"%\s*(?=\d)", "yüzde ", text)
    text = re.sub(r"(\d[\d.,]*)\s*%", r"yüzde \1", text)
    text = re.sub(r"([$€₺])\s*(\d[\d.,]*\d|\d)", r"\2 \1", text)
    text = re.sub(r"[$€₺&]", lambda m: f" {SIGNS[m[0]]} ", text)
    text = re.sub(r"(?<=\d)\s?(km|cm|mm|kg|gb|mb|tl|m)(?=(?:[ydnl][a-zçğıöşü]{1,4})?\b)", lambda m: " " + UNITS[m[1]], text)
    text = re.sub(r"\b\d{1,3}(?:\.\d{3})+(?!\d)", lambda m: m[0].replace(".", ""), text)  # 800.000
    text = re.sub(r"\b(\d+)[.,](\d)(?!\d)", r"\1 virgül \2", text)  # 6.5 and 6,5
    text = re.sub(r"\b(\d+),(\d{2,})\b", r"\1 virgül \2", text)
    text = re.sub(r"\b(\d{1,2})[.:]00(?!\d)", r"\1", text)  # 12.00 is said "on iki"
    text = re.sub(r"(\d)[.:](?=\d)", r"\1 ", text)  # 11:35
    text = re.sub(r"(?<=[^\W\d])(?=\d)", " ", text)  # m16

    def ordinal(m: re.Match) -> str:
        words = number_words(int(m[1]))
        return with_ending(words, ORDINAL_ENDINGS[words.split()[-1]])

    # "19. yüzyıl", "2. dünya savaşı", but not "... 2026. Sonra ...": a long number with a full stop ends a sentence.
    text = re.sub(r"\b(\d{1,2})\.(?=\s+[^\W\d])", ordinal, text)
    return re.sub(r"(\d+)([^\W\d]*)", lambda m: " " + with_ending(number_words(int(m[1])), m[2]), text)


def roman(m: re.Match) -> str:
    ones = ["", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX"]
    return str(10 * len(m[1]) + ones.index(m[2]))


def words(text: str) -> list[str]:
    text = re.sub(r"\b(?=[IVX]{2,}\b)(X{0,3})(IX|IV|V?I{0,3})\b", roman, unicodedata.normalize("NFC", text))  # II. Dünya Savaşı
    text = text.replace("I", "ı").replace("İ", "i").lower()
    text = unicodedata.normalize("NFC", text.translate(str.maketrans("âîû", "aiu")))
    text = re.sub(r"['’‘ʼ´`′\u200b\u00ad]", "", text)
    text = spell_numbers(text)
    text = re.sub(r"\bbuçuk", "virgül beş", text)  # "iki buçuk" is also written 2,5
    return [w for w in re.findall(r"[^\W_]+", text) if not HESITATION.fullmatch(w)]


def errors(ref: list[str], hyp: list[str]) -> int:
    """Words to change, add or drop. Words that only differ in the space between them match."""
    rows = [list(range(len(hyp) + 1))]
    for i in range(1, len(ref) + 1):
        row = [i]
        for j in range(1, len(hyp) + 1):
            best = min(rows[i - 1][j] + 1, row[j - 1] + 1, rows[i - 1][j - 1] + (ref[i - 1] != hyp[j - 1]))
            for k in (2, 3):
                if i >= k and "".join(ref[i - k : i]) == hyp[j - 1]:
                    best = min(best, rows[i - k][j - 1])
                if j >= k and "".join(hyp[j - k : j]) == ref[i - 1]:
                    best = min(best, rows[i - 1][j - k])
            row.append(best)
        rows.append(row)
    return rows[-1][-1]


def interval(clips: list[tuple[int, int]], rounds: int = 2000) -> tuple[float, float, float]:
    """Errors per reference word in percent, and the 95% interval over random draws of the clips."""
    draw = random.Random(1)
    rate = lambda sample: 100 * sum(e for e, _ in sample) / max(1, sum(n for _, n in sample))
    rates = sorted(rate(draw.choices(clips, k=len(clips))) for _ in range(rounds))
    return rate(clips), rates[int(rounds * 0.025)], rates[int(rounds * 0.975) - 1]


def load_results(path: str) -> dict[str, dict]:
    with open(path, encoding="utf-8") as f:
        return {r["file"]: r for r in map(json.loads, filter(str.strip, f))}


def per_clip(scored: dict[str, tuple[int, int]]) -> list[tuple[int, int]]:
    clips: dict[str, tuple[int, int]] = {}
    for file, (e, n) in scored.items():
        name = os.path.basename(file)
        clips[name] = (clips.get(name, (0, 0))[0] + e, clips.get(name, (0, 0))[1] + n)
    return list(clips.values())


def main(results_path: str, list_path: str, other_path: str | None = None) -> None:
    with open(list_path, encoding="utf-8") as f:
        refs = {p: words(r) for p, r in (line.rstrip("\n").split("\t")[:2] for line in f if line.strip())}
    results = load_results(results_path)
    missing = [f for f in refs if f not in results]
    if missing:
        sys.exit(f"{len(missing)} of {len(refs)} files have no result, the first is {missing[0]}")

    def score(rows: dict[str, dict], field: str) -> dict[str, tuple[int, int]]:
        return {f: (errors(ref, words(rows[f][field])), len(ref)) for f, ref in refs.items()}

    print(f"{len(refs)} files, {sum(map(len, refs.values()))} words")
    fields = ["live"] + (["refined"] if any(results[f].get("refined") is not None for f in refs) else [])
    for field in fields:
        print("{:8} WER {:5.1f}%  (95%: {:.1f} to {:.1f})".format(field, *interval(per_clip(score(results, field)))))
    sentences = [s for f in refs for s in results[f].get("sentences", []) if s.get("refineMs") is not None]
    for key, what in (("refineMs", "the model's work"), ("waitMs", "end of sentence to better text")):
        times = sorted(s[key] for s in sentences)
        if times:
            print(f"{what}: half under {times[len(times) // 2]} ms, 9 of 10 under {times[int(len(times) * 0.9)]} ms, longest {times[-1]} ms, {len(times)} sentences")
    if other_path:
        a, b = score(results, "refined"), score(load_results(other_path), "refined")
        difference = interval(per_clip({f: (a[f][0] - b[f][0], a[f][1]) for f in refs}))
        print("difference to {}: {:+.1f} points  (95%: {:+.1f} to {:+.1f})".format(os.path.basename(other_path), *difference))


class Test(unittest.TestCase):
    def same(self, ref: str, hyp: str) -> None:
        self.assertEqual(errors(words(ref), words(hyp)), 0, f"{words(ref)} / {words(hyp)}")

    def test_writing_the_same_words_differently_is_no_error(self):
        self.same("İSTANBUL'da 15 kişi", "istanbulda on beş kişi")
        self.same("IŞIK, İLK.", "ışık ilk")
        self.same("Kâğıt hâlâ resmî!", "kağıt hala resmi")
        self.same("yurt dışı hiçbir", "yurtdışı hiç bir")
        self.same("e-posta, geri bildirim", "eposta geribildirim")
        self.same("I\u0307stanbul", "istanbul")

    def test_numbers_as_digits_or_as_words(self):
        self.same("2026", "iki bin yirmi altı")
        self.same("%15 ve %3,5", "yüzde on beş ve yüzde üç virgül beş")
        self.same("3,5 6.5 2,5 saat", "üç virgül beş altı virgül beş iki buçuk saat")
        self.same("800.000'den fazla, 1.100 kişi", "sekiz yüz binden fazla bin yüz kişi")
        self.same("saat 11:35'te, 12.00'de", "saat on bir otuz beşte on ikide")
        self.same("19. yüzyıl, 2. Dünya Savaşı", "on dokuzuncu yüzyıl ikinci dünya savaşı")
        self.same("Yıl 2026. Sonra", "yıl iki bin yirmi altı sonra")
        self.same("1960'lar, 20li, 4'ü, 1'inci, 4'üncü", "bin dokuz yüz altmışlar yirmili dördü birinci dördüncü")
        self.same("70 km'ye, 35 mm'dir, 5 maç", "yetmiş kilometreye otuz beş milimetredir beş maç")
        self.same("$100, 100 $ ve 50 TL", "yüz dolar yüz dolar ve elli lira")
        self.same("M16", "m on altı")
        self.same("1.000.000", "bir milyon")
        self.same("XIX. yüzyıl, II. Dünya Savaşı, III'ün", "on dokuzuncu yüzyıl ikinci dünya savaşı üçün")

    def test_hesitation_is_not_counted(self):
        self.same("Eee, şey, hımm evet", "şey evet")
        self.assertEqual(words("e hem ama o em"), ["e", "hem", "ama", "o", "em"])

    def test_wrong_words_are_counted(self):
        self.assertEqual(errors(words("ürünleri bugün aldık"), words("ürünler bugün aldık")), 1)
        self.assertEqual(errors(words("geldi mi"), words("geldi")), 1)
        self.assertEqual(errors(words("geldi"), words("geldi izlediğiniz için teşekkür ederim")), 4)
        self.assertEqual(errors(words("on beş"), words("elli beş")), 1)
        self.assertEqual(errors(words("sıkıldı"), words("sikildi")), 1)
        self.assertEqual(errors(words("bir iki üç"), []), 3)

    def test_the_interval_holds_the_rate_and_narrows_with_more_clips(self):
        few, many = [(1, 10), (0, 10), (3, 10)] * 5, [(1, 10), (0, 10), (3, 10)] * 100
        rate, low, high = interval(few, 500)
        self.assertTrue(low < rate < high)
        self.assertAlmostEqual(rate, 100 * 4 / 30)
        self.assertLess(interval(many, 500)[2] - interval(many, 500)[1], high - low)


if __name__ == "__main__":
    if sys.argv[1:] == ["--test"]:
        unittest.main(argv=sys.argv[:1])
    elif len(sys.argv) in (3, 4):
        main(*sys.argv[1:])
    else:
        sys.exit(__doc__)
