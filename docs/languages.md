# Languages

Spanish, English, Portuguese (Brazil), French, Italian, German, Russian, Simplified
Chinese, Japanese, Korean, Ukrainian, Polish and Indonesian: the same as DBine, with the
same approach.

Kravn follows the editor's language. `kravn-code.language` changes the panel and the
notices; commands, settings and the first-steps guide always follow the editor. If the
editor's language isn't in the list, Kravn uses English.

## How it works

- Spanish is the source. The text itself is the key: `say("Enviar código")`.
- `locales/<code>.json` holds each translation, and
  `locales/languages.json` the list. If a text is missing, it stays in Spanish.
- `{}` takes a value. `{1}` and `{2}` change the order.
- The core writes in Spanish and the panel translates it by pattern.
- `package.json` and the guide stay in Spanish in the repository.
  `scripts/i18n/manifest.py` writes their translations while building.

## Adding a text

1. Write it in Spanish with `say(…)`.
2. Add it to the twelve files, following `scripts/i18n/GLOSSARY.md`.
3. Run `python3 scripts/i18n/check.py`. If a text is written the same as in English or
   Spanish, list it in `scripts/i18n/same_as_en/<code>.txt`.

## Adding a language

Add it to `languages.json` and to the `language` setting in `../kravn-code/extension/package.json`,
write its file, and run the check. The build stops if anything is missing.
