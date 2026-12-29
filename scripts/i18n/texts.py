"""Todos los textos en español que Kravn muestra, sacados del código. Lo usan check.py y manifest.py."""
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# La extensión del editor, que usa los mismos idiomas.
EXT = ROOT.parent / "kravn-code/extension"
LOCALES = ROOT / "locales"
# La app de escritorio.
APP = ROOT.parent / "kravn-local"
# Usar la computadora: la app le presta la traducción.
COMPUTER = ROOT.parent / "kravn-computer/src"
LANGUAGES = json.loads((LOCALES / "languages.json").read_text())
GUIDES = sorted((EXT / "media/guide").glob("*.md"))
VISIBLE = {"title", "description", "enumDescriptions", "enumItemLabels", "displayName"}
# Nombres propios y de idiomas: iguales en todos.
SAME = {"Kravn Code", "Chat"} | {l["name"] for l in LANGUAGES}


def load(code):
    return json.loads((LOCALES / f"{code}.json").read_text())


def plain(text):
    """`{name}` y `{e:#}` son `{}` para el catálogo."""
    return re.sub(r"\{[^{}]*\}", "{}", text)


def manifest_texts(node, inside=False):
    """(contenedor, clave, texto) de cada texto visible de package.json."""
    items = node.items() if isinstance(node, dict) else enumerate(node)
    for key, value in list(items):
        visible = inside if isinstance(node, list) else key in VISIBLE
        if isinstance(value, str):
            if visible and value not in SAME:
                yield node, key, value
        elif isinstance(value, (dict, list)):
            yield from manifest_texts(value, visible)


def manifest():
    data = json.loads((EXT / "package.json").read_text())
    return data, list(manifest_texts({"description": data["description"], "contributes": data["contributes"]}))


def guide_lines(path):
    return [line for line in path.read_text().splitlines() if re.search(r"\w", line)]


def required():
    """Lo que tiene que estar sí o sí en los catálogos: {texto: de dónde sale}."""
    found = {}
    for path in [p for d in (ROOT / "crates/kravn-panel/src", APP / "ui/src", APP / "src-tauri/src", COMPUTER) for p in d.glob("*.rs")]:
        code = path.read_text().split("#[cfg(test)]")[0]
        for text in re.findall(r'\bsay\((?:&format!\()?"((?:[^"\\]|\\.)*)"', code):
            found[plain(text)] = path.name
        # Los de los menús y los ajustes de la app, que se traducen al armarlos.
        for text in re.findall(r'\b(?:(?:item|toggle|small|step|section)\("\w+", |tab\(|sure\()"([^"]+)"', code) + re.findall(r'\bsure\("[^"]+", "([^"]+)"', code):
            found[text] = path.name
    for path in EXT.glob("*.js"):
        for args in re.findall(r"\bsay\(((?:[^()']|'(?:[^'\\]|\\.)*')*)", path.read_text()):
            for text in re.findall(r"'((?:[^'\\]|\\.)*)'", args):
                found[text] = path.name
    for _, _, text in manifest()[1]:
        found[text] = "package.json"
    for path in GUIDES:
        for line in guide_lines(path):
            found[line] = path.name
    return found


def unused(texts):
    """Los del catálogo que ya no aparecen en ningún lado del código."""
    code = "\n".join(p.read_text().replace('\\"', '"').replace("\\n", "\n") for p in [*(ROOT / "crates").rglob("*.rs"), *(APP / "ui/src").glob("*.rs"), *(APP / "src-tauri/src").glob("*.rs"), *COMPUTER.glob("*.rs"), *EXT.glob("*.js")] if p.parts[-3] != "kravn-say")
    used = required()
    return [t for t in texts if t not in used and not re.search(r"\{[^{}]*\}".join(map(re.escape, t.split("{}"))), code)]
