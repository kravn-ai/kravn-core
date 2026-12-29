"""Pone la versión del tag en los archivos que la llevan. Uso: version.py 1.2.3"""
import re
import sys
from pathlib import Path

version = sys.argv[1]
if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?", version):
    sys.exit(f"El tag no es una versión: {version}")
# El navegador y el editor solo aceptan números.
plain = version.split("-")[0]
FILES = {
    "Cargo.toml": (r'(?m)^version = "[^"]+"', f'version = "{version}"'),
    "extension/package.json": (r'"version": "[^"]+"', f'"version": "{plain}"'),
    "extension/manifest.json": (r'"version": "[^"]+"', f'"version": "{plain}"'),
    "src-tauri/tauri.conf.json": (r'"version": "[^"]+"', f'"version": "{version}"'),
}
for name, (old, new) in FILES.items():
    path = Path(name)
    if path.exists():
        text, count = re.subn(old, new, path.read_text(), count=1)
        if not count:
            sys.exit(f"{name} no tiene versión")
        path.write_text(text)
        print(new.strip())
