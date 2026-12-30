#!/bin/bash
# Compila lo que comparten la app, el editor y el navegador, y lo deja en dist/.
#
# Con PLATFORM, para otro sistema y en dist-$PLATFORM/. Los nombres son los de VS Code: darwin-arm64, darwin-x64,
# linux-x64, linux-arm64, win32-x64 y win32-arm64. En Windows corre con Git Bash.
set -euo pipefail
cd "$(dirname "$0")/.."

host() {
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) echo darwin-arm64 ;;
    Darwin-*) echo darwin-x64 ;;
    Linux-aarch64 | Linux-arm64) echo linux-arm64 ;;
    Linux-*) echo linux-x64 ;;
    # En ARM, Git Bash es un programa x64 y solo lo dice el nombre del sistema.
    *ARM64* | *-aarch64) echo win32-arm64 ;;
    *) echo win32-x64 ;;
  esac
}
FOR="${PLATFORM:-$(host)}"
OUT="dist${PLATFORM:+-$PLATFORM}"
# Las herramientas de Visual Studio leen una variable con el mismo nombre para otra cosa.
export -n PLATFORM

TAG=rust-v0.180.0
case "$FOR" in
  darwin-arm64) TRIPLE=aarch64-apple-darwin SHA=7ccbc8fe7dee6e607b6c112327a1462c794f4a494eb3ce5f8d8a2b3764c43588 ;;
  darwin-x64) TRIPLE=x86_64-apple-darwin SHA=cc067ea3b7eb44755eb0f1bdfd7181189f2f9982aa189924bd3eca27cf958fff ;;
  linux-x64) TRIPLE=x86_64-unknown-linux-musl SHA=16c2e25259ffa3d225efabef97df62222e121c37f0c14e25e08d98d0c1ef6351 ;;
  linux-arm64) TRIPLE=aarch64-unknown-linux-musl SHA=0b32b8f991453c5fd558e357eead3db600e8933c17d62c206a40e3c7cdcfae88 ;;
  win32-x64) TRIPLE=x86_64-pc-windows-msvc SHA=08bea6b41148358cae01a29158ad0019dc5423080c972c6ec5a83a259276a9f4 ;;
  win32-arm64) TRIPLE=aarch64-pc-windows-msvc SHA=7e1503dc5f50ec1d139ecb082b866bb35b2fe5a685d687ecda8e005782ce761e ;;
  *) echo "PLATFORM no es una plataforma conocida: $FOR" >&2; exit 1 ;;
esac
PKG=codex-app-server-package-$TRIPLE.tar.gz
EXE=
case "$FOR" in win32-*) EXE=.exe ;; esac

if command -v shasum >/dev/null; then SUM=(shasum -a 256); else SUM=(sha256sum); fi
# En Windows suele llamarse solo python, y sin esto lee y escribe con la codificación del sistema.
PYTHON=python3
"$PYTHON" -c '' 2>/dev/null || PYTHON=python
export PYTHONUTF8=1

mkdir -p vendor
if ! echo "$SHA  vendor/$PKG" | "${SUM[@]}" -c - >/dev/null 2>&1; then
  curl -fL -o "vendor/$PKG" "https://github.com/openai/codex/releases/download/$TAG/$PKG"
  echo "$SHA  vendor/$PKG" | "${SUM[@]}" -c -
fi
for f in LICENSE NOTICE; do
  [ -s "vendor/$f" ] || curl -fsSL -o "vendor/$f" "https://raw.githubusercontent.com/openai/codex/$TAG/$f"
done

"$PYTHON" scripts/i18n/check.py

TARGET="${CARGO_TARGET_DIR:-target}"
BUILT="$TARGET/release"
if [ "$OUT" = dist ]; then
  cargo build --release -p kravn-core
else
  BUILT="$TARGET/$TRIPLE/release"
  # Es lo que se publica: sin las carpetas de quien compila adentro del programa.
  native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
  AT="$(native "$HOME")=/home"
  HERE="$(native "$(cd .. && pwd)")=/kravn"
  FLAGS="${RUSTFLAGS:-} --remap-path-prefix=$AT --remap-path-prefix=$HERE"
  CARGO=(cargo)
  CRT=
  if [ -n "$EXE" ]; then
    # Con esto no hace falta que la computadora tenga instalado el runtime de Visual C++.
    CRT=" -C target-feature=+crt-static"
    # Desde una Mac o Linux, con las bibliotecas de Windows que baja cargo-xwin.
    case "$(uname -s)" in Darwin | Linux) CARGO=(cargo xwin) ;; esac
  else
    # Lo mismo para lo que está en C.
    export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$AT -ffile-prefix-map=$HERE"
  fi
  rustup target add "$TRIPLE"
  RUSTFLAGS="$FLAGS$CRT" "${CARGO[@]}" build --release -p kravn-core --target "$TRIPLE"
  export RUSTFLAGS="$FLAGS"
fi
cargo build --release -p kravn-panel --target wasm32-unknown-unknown

# Se arma aparte: si algo falla, queda lo anterior.
rm -rf "$OUT.new"
mkdir -p "$OUT.new/bin/engine"
cp "$BUILT/kravn-core$EXE" "$OUT.new/bin/"
# La app solo deja usar la computadora a un Kravn con su misma firma. Sin certificado, el resto funciona igual.
if [ "$(uname -s)" = Darwin ] && [ "${FOR%-*}" = darwin ]; then
  SIGN="${APPLE_SIGNING_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)}"
  [ -z "$SIGN" ] || codesign --force --options runtime --timestamp=none --identifier com.addlayer.kravn.core -s "$SIGN" "$OUT.new/bin/kravn-core"
fi
tar xzf "vendor/$PKG" -C "$OUT.new/bin/engine"
cp vendor/LICENSE vendor/NOTICE "$OUT.new/bin/engine/"
cp -R web locales "$OUT.new/"
wasm-bindgen --target web --no-typescript --out-dir "$OUT.new/web/panel" "$TARGET/wasm32-unknown-unknown/release/kravn_panel.wasm"
rm -rf "$OUT"
mv "$OUT.new" "$OUT"
