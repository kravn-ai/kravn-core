//! Sesiones de Claude Code y de Codex hechas fuera de Kravn, para seguirlas acá.
//! Solo se leen: la original queda como estaba y Kravn sigue sobre una copia.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context, Result};
use kravn_protocol::{Entry, Event, Outside, ProviderId};
use serde_json::Value;

/// Las que se ofrecen, de la más nueva a la más vieja.
const MAX: usize = 60;
const TITLE_CHARS: usize = 80;
/// De cada acción alcanza con saber qué se hizo.
const DETAIL_CHARS: usize = 4_000;

pub struct Session {
    pub title: String,
    pub model: String,
    pub entries: Vec<Entry>,
    /// Si el programa puede seguirla desde la carpeta abierta.
    pub resumable: bool,
}

/// `open`: las de Claude Code que están abiertas ahora.
pub fn list(home: &Path, root: &Path, open: &[String]) -> Vec<Outside> {
    let mut all: Vec<(u64, ProviderId, PathBuf)> = claude_files(home, root).into_iter().map(|p| (ProviderId::Claude, p))
        .chain(codex_files(home).into_iter().map(|p| (ProviderId::Codex, p)))
        .filter_map(|(kind, p)| Some((modified(&p)?, kind, p)))
        .collect();
    all.sort_by_key(|(at, ..)| std::cmp::Reverse(*at));
    let names = codex_names(home);
    let found = all.into_iter().filter_map(|(updated, provider, path)| {
        let (id, title) = match provider {
            ProviderId::Claude => (stem(&path), claude_title(&path, root)?),
            _ => {
                let id = codex_id(&path, root)?;
                let title = names.get(&id).cloned().or_else(|| codex(&path).ok()?.first())?;
                (id, title)
            }
        };
        Some(Outside { open: open.contains(&id), provider, id, title: short(&title), updated })
    });
    found.take(MAX).collect()
}

pub fn read(home: &Path, cwd: &Path, root: &Path, provider: ProviderId, id: &str) -> Result<Session> {
    let missing = "No se encontró esa sesión";
    let (path, mut parsed) = match provider {
        ProviderId::Claude => {
            let path = claude_files(home, root).into_iter().find(|p| stem(p) == id).context(missing)?;
            let parsed = claude(&path)?;
            (path, parsed)
        }
        ProviderId::Codex => {
            let path = codex_files(home).into_iter().find(|p| codex_id(p, root).as_deref() == Some(id)).context(missing)?;
            let parsed = codex(&path)?;
            (path, parsed)
        }
        ProviderId::Antigravity | ProviderId::Ollama => bail!(missing),
    };
    if parsed.entries.is_empty() {
        bail!("Esa sesión no tiene mensajes");
    }
    let named = match provider {
        ProviderId::Claude => claude_title(&path, root),
        _ => codex_names(home).remove(id),
    };
    let title = short(&named.or_else(|| parsed.first()).unwrap_or_default());
    // Claude Code busca la sesión en la carpeta desde la que se lo llama.
    let resumable = provider != ProviderId::Claude || path.parent().and_then(Path::file_name).is_some_and(|n| same(&n.to_string_lossy(), &slug(cwd)));
    Ok(Session { title, model: std::mem::take(&mut parsed.model), entries: parsed.entries, resumable })
}

/// La charla completa como texto, para que un modelo pueda consultarla.
pub fn markdown(title: &str, entries: &[Entry]) -> String {
    let mut out = format!("# {title}\n");
    for e in entries {
        match e {
            Entry::User { text, .. } => out.push_str(&format!("\n## Usuario\n\n{}\n", text.trim())),
            Entry::Event { event: Event::Text { delta, .. } } => out.push_str(&format!("\n{}\n", delta.trim())),
            Entry::Event { event: Event::Tool { title, detail, .. } } if title == "Pregunta" => out.push_str(&format!("\n**Pregunta:** {}\n", detail.trim())),
            Entry::Event { event: Event::Tool { title, .. } } => out.push_str(&format!("\n- {title}\n")),
            _ => {}
        }
    }
    out
}

#[derive(Default)]
struct Parsed {
    model: String,
    entries: Vec<Entry>,
    tools: HashMap<String, usize>,
}

impl Parsed {
    fn user(&mut self, text: &str, at: Option<u64>) {
        if !text.trim().is_empty() {
            self.entries.push(Entry::User { text: text.trim().into(), at, attachments: vec![] });
        }
    }

    fn event(&mut self, event: Event) {
        self.entries.push(Entry::Event { event });
    }

    fn text(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.event(Event::Text { chat: String::new(), delta: format!("{}\n\n", text.trim()) });
        }
    }

    fn tool(&mut self, id: &str, title: String, detail: &str) {
        self.tools.insert(id.into(), self.entries.len());
        let detail = detail.chars().take(DETAIL_CHARS).collect();
        self.event(Event::Tool { chat: String::new(), id: id.into(), title, detail, done: true, ok: true, about: String::new(), output: String::new() });
    }

    /// Lo que contestó el usuario a una pregunta es parte de la charla; el resto de las salidas no.
    fn result(&mut self, id: &str, output: &str, failed: bool) {
        let Some(Entry::Event { event: Event::Tool { title, detail, ok, .. } }) = self.tools.get(id).and_then(|i| self.entries.get_mut(*i)) else { return };
        *ok = !failed;
        if title == "Pregunta" {
            detail.push_str(&format!("\n\n{}", output.chars().take(DETAIL_CHARS).collect::<String>()));
        }
    }

    fn first(&self) -> Option<String> {
        self.entries.iter().find_map(|e| if let Entry::User { text, .. } = e { Some(text.clone()) } else { None })
    }
}

fn slug(path: &Path) -> String {
    path.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// En Windows, la letra del disco puede venir en mayúscula o en minúscula.
fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into()
}

fn short(title: &str) -> String {
    let line = title.trim().lines().next().unwrap_or_default();
    if line.chars().count() > TITLE_CHARS { line.chars().take(TITLE_CHARS - 1).chain(['…']).collect() } else { line.into() }
}

fn modified(path: &Path) -> Option<u64> {
    Some(path.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

fn lines(path: &Path) -> Result<impl Iterator<Item = String>> {
    let f = std::fs::File::open(path).with_context(|| format!("No se pudo leer {}", path.display()))?;
    // Una línea dañada no impide leer las demás.
    Ok(BufReader::new(f).split(b'\n').map_while(Result::ok).map(|l| String::from_utf8_lossy(&l).into_owned()))
}

fn is_jsonl(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "jsonl")
}

fn claude_files(home: &Path, root: &Path) -> Vec<PathBuf> {
    let name = slug(root);
    let inside = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| same(n, &name) || n.get(..name.len()).is_some_and(|start| same(start, &name)) && n[name.len()..].starts_with('-'));
    crate::skills::entries(&home.join(".claude/projects")).into_iter().filter(inside).flat_map(|d| crate::skills::entries(&d)).filter(|p| is_jsonl(p)).collect()
}

/// `None`: no es de este proyecto, la abrió Kravn u otro programa, o está vacía.
fn claude_title(path: &Path, root: &Path) -> Option<String> {
    let (mut named, mut first, mut here) = (None, None, false);
    for l in lines(path).ok()? {
        let title = l.contains("\"ai-title\"") || l.contains("\"custom-title\"");
        if !title && (first.is_some() || !l.contains("\"user\"")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        match v["type"].as_str() {
            // El nombre que puso el usuario vale más que el automático.
            Some("custom-title") => named = v["customTitle"].as_str().map(|t| (true, t.to_string())).or(named),
            Some("ai-title") if !matches!(named, Some((true, _))) => named = v["aiTitle"].as_str().map(|t| (false, t.to_string())).or(named),
            Some("user") => {
                if v["entrypoint"].as_str().is_some_and(|e| e.starts_with("sdk")) {
                    return None;
                }
                let cwd = Path::new(v["cwd"].as_str().unwrap_or_default());
                here |= cwd.starts_with(root);
                first = spoken(&v);
            }
            _ => {}
        }
    }
    here.then_some(())?;
    first.map(|f| named.map_or(f, |n| n.1))
}

/// Lo que escribió el usuario, sin lo que agregan el programa o los hooks.
fn spoken(v: &Value) -> Option<String> {
    let extra = |k: &str| v[k] == true;
    if extra("isMeta") || extra("isSidechain") || extra("isCompactSummary") || v["origin"]["kind"].as_str().is_some_and(|k| k != "human") {
        return None;
    }
    said(&v["message"]["content"])
}

fn said(content: &Value) -> Option<String> {
    let parts: Vec<String> = match content {
        Value::String(t) => vec![clean(t)],
        Value::Array(all) => all.iter().filter_map(|c| match c["type"].as_str()? {
            "text" | "input_text" => Some(clean(c["text"].as_str()?)),
            "image" | "input_image" => Some("[imagen]".into()),
            _ => None,
        }).collect(),
        _ => vec![],
    };
    let text = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
    (!text.is_empty()).then_some(text)
}

fn between<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let start = text.find(&format!("<{tag}>"))? + tag.len() + 2;
    Some(text[start..][..text[start..].find(&format!("</{tag}>"))?].trim())
}

/// Un comando queda como se escribió, y lo que agregó el programa se saca.
fn clean(text: &str) -> String {
    const ADDED: [&str; 11] = ["system-reminder", "ide_opened_file", "ide_selection", "ide_diagnostics", "local-command-stdout", "local-command-stderr", "local-command-caveat", "task-notification", "environment_context", "user_instructions", "turn_aborted"];
    let mut text = text.trim();
    if let Some(name) = between(text, "command-name").filter(|_| text.starts_with("<command-")) {
        return format!("/{} {}", name.trim_start_matches('/'), between(text, "command-args").unwrap_or_default()).trim().into();
    }
    if text.starts_with("[Request interrupted") || text.starts_with("# AGENTS.md instructions") {
        return String::new();
    }
    while let Some(tag) = ADDED.iter().find(|t| text.strip_prefix('<').and_then(|r| r.strip_prefix(**t)).is_some_and(|r| r.starts_with(['>', ' ']))) {
        let end = format!("</{tag}>");
        let Some(at) = text.find(&end) else { return String::new() };
        text = text[at + end.len()..].trim();
    }
    // La extensión de Codex pone el archivo abierto antes del pedido.
    text.strip_prefix("# Context from my IDE setup:").and_then(|t| t.split_once("## My request for Codex:")).map_or(text, |(_, t)| t).trim().into()
}

fn claude(path: &Path) -> Result<Parsed> {
    let mut p = Parsed::default();
    for l in lines(path)? {
        if !["\"user\"", "\"assistant\"", "\"queued_command\""].iter().any(|k| l.contains(k)) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        let at = v["timestamp"].as_str().and_then(seconds);
        match v["type"].as_str() {
            Some("user") => {
                for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_result") {
                    let output = c["content"].as_str().map(Into::into).or_else(|| said(&c["content"])).unwrap_or_default();
                    p.result(c["tool_use_id"].as_str().unwrap_or_default(), &output, c["is_error"] == true);
                }
                if let Some(text) = spoken(&v) {
                    p.user(&text, at);
                }
            }
            // Lo que se escribió mientras el modelo trabajaba.
            Some("attachment") if v["isSidechain"] != true => {
                let a = &v["attachment"];
                if a["type"] == "queued_command" && a["commandMode"] != "task-notification" && a["origin"]["kind"].as_str().is_none_or(|k| k == "human") {
                    p.user(&said(&a["prompt"]).unwrap_or_default(), at);
                }
            }
            Some("assistant") if v["isSidechain"] != true => {
                if let Some(m) = v["message"]["model"].as_str().filter(|m| !m.starts_with('<')) {
                    p.model = m.into();
                }
                for c in v["message"]["content"].as_array().into_iter().flatten() {
                    match c["type"].as_str() {
                        Some("text") => p.text(c["text"].as_str().unwrap_or_default()),
                        Some("tool_use") => {
                            let (title, detail) = crate::providers::claude::describe(c["name"].as_str().unwrap_or_default(), &c["input"]);
                            p.tool(c["id"].as_str().unwrap_or_default(), title, &detail);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // Kravn nombra a los modelos de Claude por familia.
    p.model = ["fable", "opus", "sonnet", "haiku"].into_iter().find(|f| p.model.contains(f)).unwrap_or("opus").into();
    Ok(p)
}

fn codex_files(home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![home.join(".codex/sessions")];
    let mut found = vec![];
    while let Some(d) = dirs.pop() {
        for p in crate::skills::entries(&d) {
            if is_jsonl(&p) {
                found.push(p);
            } else if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    found
}

/// El identificador, si es una conversación de este proyecto que no abrió Kravn.
fn codex_id(path: &Path, root: &Path) -> Option<String> {
    let head: Value = serde_json::from_str(&lines(path).ok()?.next()?).ok()?;
    let p = &head["payload"];
    let ours = p["originator"] == "kravn-code" || p["source"].is_object();
    (!ours && Path::new(p["cwd"].as_str()?).starts_with(root)).then(|| p["id"].as_str().map(Into::into))?
}

fn codex_names(home: &Path) -> HashMap<String, String> {
    let all = lines(&home.join(".codex/session_index.jsonl")).into_iter().flatten().filter_map(|l| serde_json::from_str::<Value>(&l).ok());
    all.filter_map(|v| Some((v["id"].as_str()?.into(), v["thread_name"].as_str().filter(|n| !n.is_empty())?.into()))).collect()
}

fn codex(path: &Path) -> Result<Parsed> {
    let mut p = Parsed::default();
    for l in lines(path)? {
        if !l.contains("\"response_item\"") && !l.contains("\"turn_context\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        let item = &v["payload"];
        if v["type"] == "turn_context" {
            p.model = item["model"].as_str().unwrap_or(&p.model).into();
            continue;
        }
        let field = |k: &str| item[k].as_str().unwrap_or_default();
        match (field("type"), field("role")) {
            ("message", "user") => p.user(&said(&item["content"]).unwrap_or_default(), v["timestamp"].as_str().and_then(seconds)),
            ("message", "assistant") => {
                for c in item["content"].as_array().into_iter().flatten() {
                    p.text(c["text"].as_str().unwrap_or_default());
                }
            }
            ("function_call" | "custom_tool_call", _) => {
                let input = [field("arguments"), field("input")].concat();
                let title = if ["shell", "exec_command", "exec"].contains(&field("name")) { "Comando" } else if field("name") == "apply_patch" { "Cambios en archivos" } else { field("name") };
                p.tool(field("call_id"), title.into(), &input);
            }
            ("local_shell_call", _) => p.tool(field("call_id"), "Comando".into(), &item["action"]["command"].to_string()),
            _ => {}
        }
    }
    Ok(p)
}

/// "2026-12-27T22:17:56.865Z" → segundos desde 1970.
pub(crate) fn seconds(iso: &str) -> Option<u64> {
    let n = |a: usize, b: usize| iso.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let y = if m <= 2 { y - 1 } else { y };
    let day = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = y * 365 + y / 4 - y / 100 + y / 400 + day - 719_468;
    u64::try_from(days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn put(path: &Path, all: &[Value]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, all.iter().map(|v| format!("{v}\n")).collect::<String>() + "{rota").unwrap();
    }

    fn see(s: &Session) -> Vec<String> {
        s.entries.iter().map(|e| match e {
            Entry::User { text, .. } => format!("U {text}"),
            Entry::Event { event: Event::Text { delta, .. } } => format!("A {}", delta.trim()),
            Entry::Event { event: Event::Tool { title, detail, ok, .. } } => format!("T {title}|{detail}|{ok}"),
            _ => "?".into(),
        }).collect()
    }

    #[test]
    fn a_claude_session_comes_whole_and_without_what_the_program_added() {
        let home = tempfile::tempdir().unwrap();
        let root = Path::new("/a/mi.app");
        let dir = home.path().join(".claude/projects/-a-mi-app");
        let user = |content: Value| json!({"type": "user", "cwd": "/a/mi.app", "entrypoint": "claude-vscode", "timestamp": "2026-12-27T22:17:56.865Z", "message": {"content": content}});
        let bot = |content: Value| json!({"type": "assistant", "message": {"model": "claude-sonnet-5-6", "content": [content]}});
        let with = |mut v: Value, k: &str, x: Value| { v[k] = x; v };
        put(&dir.join("s1.jsonl"), &[
            user(json!([{"type": "text", "text": "<ide_opened_file>abrió x</ide_opened_file>"}, {"type": "text", "text": "Usemos Postgres"}])),
            with(user(json!("interno")), "isMeta", json!(true)),
            with(user(json!("resumen")), "isCompactSummary", json!(true)),
            with(user(json!("aviso")), "origin", json!({"kind": "task-notification"})),
            with(user(json!("sigue")), "origin", json!({"kind": "human"})),
            user(json!("<command-message>brag</command-message>\n<command-name>/brag</command-name>\n<command-args>un video</command-args>")),
            bot(json!({"type": "text", "text": "Dale"})),
            bot(json!({"type": "tool_use", "id": "t1", "name": "AskUserQuestion", "input": {"questions": [{"question": "¿Cuál?", "options": []}]}})),
            user(json!([{"type": "tool_result", "tool_use_id": "t1", "content": "La segunda"}])),
            bot(json!({"type": "tool_use", "id": "t2", "name": "Bash", "input": {"command": "ls"}})),
            user(json!([{"type": "tool_result", "tool_use_id": "t2", "is_error": true, "content": "largo"}])),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "human"}, "prompt": [{"type": "text", "text": "y otra cosa"}]}}),
            json!({"type": "ai-title", "aiTitle": "Base de datos"}),
        ]);
        put(&dir.join("s2.jsonl"), &[with(user(json!("de Kravn")), "entrypoint", json!("sdk-cli"))]);
        put(&home.path().join(".claude/projects/-a-mi-app-otra/s3.jsonl"), &[with(user(json!("otro proyecto")), "cwd", json!("/a/mi.app-otra"))]);
        let all = list(home.path(), root, &["s1".into()]);
        assert_eq!(all.iter().map(|s| (s.id.as_str(), s.title.as_str(), s.open)).collect::<Vec<_>>(), [("s1", "Base de datos", true)]);
        let s = read(home.path(), root, root, ProviderId::Claude, "s1").unwrap();
        assert_eq!((s.title.as_str(), s.model.as_str(), s.resumable), ("Base de datos", "sonnet", true));
        assert_eq!(see(&s), ["U Usemos Postgres", "U sigue", "U /brag un video", "A Dale", "T Pregunta|¿Cuál?\n\nLa segunda|true", "T Ejecutar comando|ls|false", "U y otra cosa"]);
        assert!(matches!(s.entries[0], Entry::User { at: Some(1_798_409_876), .. }));
        assert!(!read(home.path(), &root.join("sub"), root, ProviderId::Claude, "s1").unwrap().resumable);
        assert!(read(home.path(), root, root, ProviderId::Claude, "../s1").is_err());
        assert!(markdown(&s.title, &s.entries).contains("La segunda"));
    }

    #[test]
    fn a_codex_session_is_found_by_its_folder() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join(".codex/sessions/2026/12/27");
        let head = |id: &str, cwd: &str, by: &str| json!({"type": "session_meta", "payload": {"id": id, "cwd": cwd, "originator": by, "source": "vscode"}});
        let item = |v: Value| json!({"type": "response_item", "payload": v});
        put(&day.join("rollout-1.jsonl"), &[
            head("c1", "/a/b/web", "codex_vscode"),
            json!({"type": "turn_context", "payload": {"model": "gpt-6.1-terra"}}),
            item(json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "reglas"}]})),
            item(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>x</environment_context>"}]})),
            item(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "# Context from my IDE setup:\n\nx\n\n## My request for Codex:\nHola"}]})),
            item(json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Buenas"}]})),
            item(json!({"type": "custom_tool_call", "call_id": "1", "name": "apply_patch", "input": "+a"})),
        ]);
        put(&day.join("rollout-2.jsonl"), &[head("c2", "/a/b", "kravn-code")]);
        put(&day.join("rollout-3.jsonl"), &[head("c3", "/z", "codex_vscode")]);
        let root = Path::new("/a/b");
        assert_eq!(list(home.path(), root, &[]).iter().map(|s| (s.id.as_str(), s.title.as_str())).collect::<Vec<_>>(), [("c1", "Hola")]);
        let s = read(home.path(), root, root, ProviderId::Codex, "c1").unwrap();
        assert_eq!((s.model.as_str(), see(&s)), ("gpt-6.1-terra", vec!["U Hola".to_string(), "A Buenas".into(), "T Cambios en archivos|+a|true".into()]));
    }
}
