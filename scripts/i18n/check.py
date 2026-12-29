#!/usr/bin/env python3
"""Revisa los idiomas: textos sin traducir, que sobran, o con lugares y comandos distintos a los del español."""
import re
import sys
from pathlib import Path

from texts import EXT, LANGUAGES, load, manifest, required, unused

problems = []
used = required()
english = load("en")

for text, where in used.items():
    if text not in english:
        problems.append(f"en: falta «{text}» ({where})")
problems += [f"en: ya no se usa «{text}»" for text in unused(english)]

setting = manifest()[0]["contributes"]["configuration"]["properties"]["kravn-code.language"]
if setting["enum"][1:] != [l["code"] for l in LANGUAGES]:
    problems.append("package.json: la lista de idiomas no coincide con languages.json")


def marks(text):
    """Lo que tiene que quedar igual: código, comandos y negritas."""
    return sorted(re.findall(r"`[^`]*`|\(command:[^)]*\)|\*\*", text))


def holes(text):
    found = re.findall(r"\{(\d?)\}", text)
    return sorted(int(n) if n else i + 1 for i, n in enumerate(found))


# Textos que se escriben igual en otro idioma. `all` vale para todos.
same = {p.stem: set(p.read_text().splitlines()) for p in (Path(__file__).parent / "same_as_en").glob("*.txt")}

for code in (l["code"] for l in LANGUAGES if l["code"] != "es"):
    try:
        texts = load(code)
    except (OSError, ValueError) as e:
        problems.append(f"{code}: {e}")
        continue
    problems += [f"{code}: falta «{t}»" for t in english if t not in texts]
    problems += [f"{code}: sobra «{t}»" for t in texts if t not in english]
    for text, value in texts.items():
        if not value.strip():
            problems.append(f"{code}: vacío «{text}»")
        if holes(text) != holes(value):
            problems.append(f"{code}: lugares distintos en «{text}» → «{value}»")
        if marks(text) != marks(value):
            problems.append(f"{code}: código o comandos distintos en «{text}» → «{value}»")
        copied = value == text or (code != "en" and value == english.get(text))
        if copied and re.search(r"[^\W\d_]{4}", re.sub(r"\{\d?\}", "", text)) and not {text, value} & (same.get(code, set()) | same.get("all", set())):
            problems.append(f"{code}: parece sin traducir «{text}» → «{value}»")

print("\n".join(problems) or f"{len(LANGUAGES)} idiomas, {len(english)} textos: bien")
sys.exit(bool(problems))
