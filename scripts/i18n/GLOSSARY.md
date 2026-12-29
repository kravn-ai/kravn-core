# Cómo traducir Kravn

Kravn Code es un panel de chat dentro de VS Code para programar con Claude, GPT o modelos locales. Los textos se escriben en español (Argentina), que es la clave. Cada idioma es un archivo de `extension/locales`, con las mismas claves y en el mismo orden que `en.json`.

- El español manda; el inglés ayuda a entender el contexto.
- Frases cortas y naturales, como las de VS Code en ese idioma. Son botones, avisos y ajustes: que entren en un panel angosto.
- Trato: pt você, fr vous, it tu, de Sie, ru вы (en minúscula), uk ви, pl impersonal o tú sin "Pan", id Anda, ja です・ます, ko 해요/합니다, zh 你.
- `{}` se completa con un valor. Si el idioma pide otro orden, usar `{1}` y `{2}` en todos los lugares del texto. El valor puede ser un número: elegir una forma que sirva para cualquiera ("Шагов: {}", "{} дн.").
- Quedan igual: lo que va entre comillas invertidas, `(command:…)`, `**`, `#`, `|`, los saltos de línea, y los nombres Kravn, Claude, Claude Code, GPT, Codex, ChatGPT, Ollama, Anthropic Console, MCP, git, Git LFS, Python, AGENTS.md.
- Comillas del idioma: « » en fr, ru, uk; „ “ en de; „ ” en pl; 「」 en ja; “ ” en el resto.
- Los textos que empiezan en minúscula van dentro de otro o detrás de dos puntos: en minúscula también.
- Los que le piden algo al modelo ("Resolvé los conflictos…") se traducen como un pedido del usuario.

| Español | en | pt | fr | it | de | ru | zh | ja | ko | uk | pl | id |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| pestaña | tab | aba | onglet | scheda | Tab | вкладка | 标签页 | タブ | 탭 | вкладка | karta | tab |
| carpeta | folder | pasta | dossier | cartella | Ordner | папка | 文件夹 | フォルダー | 폴더 | папка | folder | folder |
| archivo | file | arquivo | fichier | file | Datei | файл | 文件 | ファイル | 파일 | файл | plik | file |
| ejecutar | run | executar | exécuter | eseguire | ausführen | выполнить | 运行 | 実行 | 실행 | виконати | uruchomić | jalankan |

Después de traducir: `python3 scripts/i18n/check.py`. Si un texto se escribe igual que en inglés o español, va en `same_as_en/<código>.txt`.
