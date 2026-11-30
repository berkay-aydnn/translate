#!/usr/bin/env python3
"""Wiktionary verisinden (kaikki.org, CC BY-SA 4.0) en↔tr sözlük dosyalarını üretir.

  build-dictionary.py <trwiktionary.jsonl.gz> <enwiktionary-Turkish.jsonl.gz> [çıktı klasörü]

  https://kaikki.org/trwiktionary/raw-wiktextract-data.jsonl.gz
  https://kaikki.org/dictionary/Turkish/kaikki.org-dictionary-Turkish.jsonl.gz

Satır: kelime<TAB>tür:karşılık|karşılık;tür:…   ya da   çekimli<TAB>>kök
Satırlar bayt sırasındadır (program ikili arama yapar).
"""
import collections
import gzip
import json
import re
import sys
from pathlib import Path

POS = {"noun": "n", "verb": "v", "adj": "a", "adv": "r", "pron": "p", "prep": "e", "postp": "e", "conj": "c",
       "intj": "i", "num": "m", "det": "d", "phrase": "f", "abbrev": "b"}
ORDER = "nvarpecimdfb"
MAX_TERMS, MAX_POS = 5, 3
LETTERS = re.compile(r"[a-zçğıöşüâîû'’ -]+\Z")
META = re.compile(r"sözcüğünün|kelimesinin|çoğul|bkz|bakınız|biçimi|alternative|plural of|abbreviation|eylemi\b|hâli\b|see ", re.I)

IRREGULAR = """went go|gone go|did do|done do|made make|got get|gotten get|took take|taken take|came come|saw see|seen see|knew know
known know|gave give|given give|found find|thought think|told tell|became become|left leave|felt feel|brought bring|began begin
begun begin|kept keep|held hold|wrote write|written write|stood stand|heard hear|meant mean|met meet|paid pay|sat sit|spoke speak
spoken speak|led lead|grew grow|grown grow|lost lose|fell fall|fallen fall|sent send|built build|understood understand|drew draw
drawn draw|broke break|broken break|spent spend|drove drive|driven drive|bought buy|wore wear|worn wear|chose choose|chosen choose
ate eat|eaten eat|ran run|said say|sold sell|taught teach|caught catch|fought fight|slept sleep|won win|flew fly|flown fly
forgot forget|forgotten forget|threw throw|thrown throw|sang sing|sung sing|swam swim|drank drink|rose rise|risen rise|shook shake
hid hide|hidden hide|stole steal|stolen steal|woke wake|laid lay|lent lend|sought seek|swore swear|froze freeze|frozen freeze
children child|men man|women woman|feet foot|teeth tooth|mice mouse|lives life|wives wife|knives knife|leaves leaf|wolves wolf
better good|best good|worse bad|worst bad"""
WORD = re.compile(r"[a-zçğıöşüâîû']+")


def english_stems(word):
    """Düzenli çekimler; program da aynı kuralları uygular (rust/src/dictionary.rs)."""
    for suffix, adds in (("ies", ["y"]), ("ied", ["y"]), ("es", ["", "e"]), ("s", [""]), ("ed", ["", "e"]), ("ing", ["", "e"])):
        if word.endswith(suffix) and len(word) - len(suffix) >= 2:
            base = word[: -len(suffix)]
            for a in adds:
                yield base + a
            if suffix in ("ed", "ing") and len(base) > 2 and base[-1] == base[-2]:
                yield base[:-1]


def lower(text, lang):
    if lang == "tr":
        text = text.replace("I", "ı").replace("İ", "i")
    return text.lower().replace("’", "'")


def terms(gloss, lang, pos):
    """Kısa karşılıkları ayırır; tanım cümlelerini atar."""
    gloss = re.sub(r"\([^()]*\)|\[[^\]]*\]", " ", gloss)
    for part in re.split(r"[,;/:]", gloss):
        part = lower(re.sub(r"\s+", " ", part).strip(" ."), lang)
        if lang == "en":
            part = re.sub(r"^(a|an|the) ", "", part)
            if pos == "v":
                part = re.sub(r"^to ", "", part)
        if 1 < len(part) <= 26 and len(part.split()) <= 3 and LETTERS.match(part) and not META.search(part):
            yield part


def main():
    trw, entr, out = sys.argv[1], sys.argv[2], Path(sys.argv[3] if len(sys.argv) > 3 else "rust/assets/dictionary")
    # table[dil][kelime][tür] = {karşılık: puan}; küçük puan önce gelir.
    table = {"en": collections.defaultdict(dict), "tr": collections.defaultdict(dict)}
    forms = {"en": {}, "tr": {}}
    senses = collections.Counter()
    own = set()  # kendi İngilizce maddesi olan kelimeler
    # Tanım ve örneklerdeki geçiş sayısı: nadir karşılıkları elemek için.
    freq = {"en": collections.Counter(), "tr": collections.Counter()}

    def count(d, lang):
        for s in d.get("senses", []):
            for text in (s.get("glosses") or []) + [e.get("translation" if lang == "en" else "text") or "" for e in s.get("examples") or []]:
                freq[lang].update(WORD.findall(lower(text, lang)))

    def add(lang, word, pos, term, score):
        word = lower(word, lang)
        if not LETTERS.match(word) or len(word) > 30 or len(word.split()) > 3 or word == term:
            return
        group = table[lang][word].setdefault(pos, {})
        # Birden çok kaynakta geçen karşılık öne çıkar.
        group[term] = min(group[term], score) - 4 if term in group else score

    def entry(d, lang, other):
        pos = POS.get(d.get("pos"))
        word = d["word"]
        if pos is None or (word[:1].isupper() and not (lang == "en" and word == "I")):
            return
        rank = 0
        for sense in d.get("senses", []):
            base = sense.get("form_of") or sense.get("alt_of")
            if base:
                root = lower(base[0].get("word", ""), lang)
                if LETTERS.match(root) and len(root.split()) == 1:
                    forms[lang].setdefault(lower(word, lang), root)
                continue
            if set(sense.get("tags") or []) & {"obsolete", "archaic", "vulgar", "derogatory", "offensive", "slur", "dated", "rare", "dialectal"}:
                continue
            for gloss in (sense.get("glosses") or [])[-1:]:
                found = list(terms(gloss, other, pos))
                for i, term in enumerate(found):
                    add(lang, word, pos, term, rank + i * 0.5)
                if found:
                    senses[lower(word, lang)] += 1
                    rank += 1
        return rank

    reverse = []
    for line in gzip.open(trw, "rt", encoding="utf-8"):
        d = json.loads(line)
        if d.get("lang_code") in ("en", "tr"):
            count(d, "tr")
        if d.get("lang_code") == "en":
            if entry(d, "en", "tr"):
                own.add(lower(d["word"], "en"))
        elif d.get("lang_code") == "tr" and d.get("pos") in POS:
            # Türkçe maddenin çeviri tablosu iki yöne de karşılık verir.
            for i, t in enumerate(t for t in d.get("translations", []) if t.get("lang_code") == "en" and t.get("word")):
                for term in terms(t["word"], "en", POS[d["pos"]]):
                    reverse.append((d["word"], POS[d["pos"]], term, 1 + i))
    for line in gzip.open(entr, "rt", encoding="utf-8"):
        d = json.loads(line)
        count(d, "en")
        entry(d, "tr", "en")
        pos = POS.get(d.get("pos"))
        if pos is None or d["word"][:1].isupper():
            continue
        for i, s in enumerate(d.get("senses", [])):
            if s.get("form_of") or set(s.get("tags") or []) & {"obsolete", "archaic", "vulgar", "derogatory", "dated", "rare", "dialectal", "offensive"}:
                continue
            for gloss in (s.get("glosses") or [])[-1:]:
                for term in terms(gloss, "en", pos):
                    reverse.append((d["word"], pos, term, 1 + i))
    def rarity(text, lang):
        return min((freq[lang][w] for w in WORD.findall(text)), default=0)

    irregular = dict(p.split() for line in IRREGULAR.splitlines() for p in line.split("|"))
    for word, pos, term, score in reverse:
        # Yalnız ters yönden gelen çekimli biçim ("books") köküne yönlenir.
        if term not in own and any(s in own for s in [irregular.get(term, ""), *english_stems(term)]):
            continue
        if rarity(lower(word, "tr"), "tr") < 6:
            continue
        # Çok anlamlı Türkçe kelimeler genellikle daha yaygındır.
        common = min(senses[lower(word, "tr")], 4) * 0.5
        add("en", term, pos, lower(word, "tr"), 4 + score - common)
        # Aynı kaynaktan gelen Türkçe→İngilizce kaydı iki kez sayılmasın.
        if term not in table["tr"].get(lower(word, "tr"), {}).get(pos, {}):
            add("tr", word, pos, term, 3 + score)

    out.mkdir(parents=True, exist_ok=True)
    for lang, other in (("en", "tr"), ("tr", "en")):
        lines = {}
        for word, groups in table[lang].items():
            best = sorted(groups.items(), key=lambda g: (min(g[1].values()) - min(len(g[1]), 4), ORDER.index(g[0])))[:MAX_POS]
            # Nadir karşılık, yaygın bir karşılık varsa atılır; yoksa sona kalır.
            for pos, t in best:
                n = {x: rarity(x, other) for x in t}
                for x in t:
                    t[x] += 6 if n[x] < 5 else 3 if n[x] < 30 else 1 if n[x] < 150 else 0
                if any(v >= 5 for v in n.values()):
                    for x in [x for x in t if n[x] < 5]:
                        del t[x]
            body = ";".join(p + ":" + "|".join(sorted(t, key=lambda x: (t[x], len(x)))[:MAX_TERMS]) for p, t in best if t)
            if body:
                lines[word] = body
        if lang == "en":
            forms[lang].update(irregular)
        for form, root in forms[lang].items():
            if (form not in lines or lang == "en" and form in irregular and form not in ("left", "saw", "found", "better", "leaves", "felt", "rose", "ground", "fell", "lives")) and root in lines and LETTERS.match(form):
                lines[form] = ">" + root
        data = "".join(f"{w}\t{b}\n" for w, b in sorted(lines.items(), key=lambda kv: kv[0].encode()))
        (out / f"{lang}-{other}.tsv").write_text(data, encoding="utf-8")
        print(lang, len(lines), "satır", sum(b[0] == ">" for b in lines.values()), "çekim", len(data.encode()) // 1024, "KB")


if __name__ == "__main__":
    main()
