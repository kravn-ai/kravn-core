#!/usr/bin/env python3
"""Traduce los comandos, los ajustes y los primeros pasos en la carpeta armada: manifest.py ../kravn-code/dist/extension

El package.json del proyecto queda en español; acá se arma el que lee el editor, con un archivo por idioma."""
import json
import sys
from pathlib import Path

from texts import GUIDES, LANGUAGES, load, manifest

out = Path(sys.argv[1])
data, texts = manifest()
keys = {}
for node, key, text in texts:
    keys.setdefault(text, f"t{len(keys) + 1}")
    node[key] = f"%{keys[text]}%"
data["description"] = f"%{keys[data['description']]}%"
(out / "package.json").write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")

for language in LANGUAGES:
    catalog = {} if language["code"] == "es" else load(language["code"])
    say = lambda text: catalog.get(text, text)
    names = [f".{e}" for e in language["editor"]] + ([""] if language["code"] == "en" else [])
    for name in names:
        nls = {key: say(text) for text, key in keys.items()}
        (out / f"package.nls{name}.json").write_text(json.dumps(nls, ensure_ascii=False, indent=1) + "\n")
        for guide in GUIDES:
            lines = "\n".join(say(line) for line in guide.read_text().splitlines()) + "\n"
            (out / "media/guide" / (f"{guide.stem}.nls{name}.md" if name else guide.name)).write_text(lines)
