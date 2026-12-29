#!/bin/bash
# Compila lo que comparten la app, el editor y el navegador, y lo deja en dist/.
set -euo pipefail
cd "$(dirname "$0")/.."

TAG=rust-v0.180.0
SHA=7ccbc8fe7dee6e607b6c112327a1462c794f4a494eb3ce5f8d8a2b3764c43588
PKG=codex-app-server-package-aarch64-apple-darwin.tar.gz

mkdir -p vendor
if ! echo "$SHA  vendor/$PKG" | shasum -a 256 -c - >/dev/null 2>&1; then
  curl -fL -o "vendor/$PKG" "https://github.com/openai/codex/releases/download/$TAG/$PKG"
  echo "$SHA  vendor/$PKG" | shasum -a 256 -c -
fi
for f in LICENSE NOTICE; do
  [ -s "vendor/$f" ] || curl -fsSL -o "vendor/$f" "https://raw.githubusercontent.com/openai/codex/$TAG/$f"
done

python3 scripts/i18n/check.py
cargo build --release -p kravn-core
cargo build --release -p kravn-panel --target wasm32-unknown-unknown

# Se arma aparte: si algo falla, queda lo anterior.
rm -rf dist.new
mkdir -p dist.new/bin/engine
cp target/release/kravn-core dist.new/bin/
# La app solo deja usar la computadora a un Kravn con su misma firma. Sin certificado, el resto funciona igual.
SIGN="${APPLE_SIGNING_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"
[ -z "$SIGN" ] || codesign --force --options runtime --timestamp=none --identifier com.addlayer.kravn.core -s "$SIGN" dist.new/bin/kravn-core
tar xzf "vendor/$PKG" -C dist.new/bin/engine
cp vendor/LICENSE vendor/NOTICE dist.new/bin/engine/
cp -R web locales dist.new/
wasm-bindgen --target web --no-typescript --out-dir dist.new/web/panel target/wasm32-unknown-unknown/release/kravn_panel.wasm
rm -rf dist
mv dist.new dist
