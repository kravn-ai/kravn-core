//! Agentes: archivos con instrucciones propias que trabajan aparte, cada uno con el modelo que indique,
//! de cualquier proveedor.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kravn_protocol::ProviderId;
use serde_json::{json, Map, Value};

use crate::skills::{entries, field, roots, split};

#[derive(Debug, Clone, PartialEq)]
pub enum Model {
    /// El mismo de la conversación.
    Inherit,
    Named(ProviderId, String),
    /// Un proveedor que Kravn todavía no tiene.
    Unknown(String),
}

#[derive(Debug, Clone)]
pub struct Agent {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub model: Model,
    /// Como la escribió el usuario, para mostrarla.
    pub model_text: String,
    pub effort: Option<String>,
    /// Con nombres de Claude Code. `None`: todas.
    pub tools: Option<Vec<String>>,
    head: String,
    path: PathBuf,
}

/// El proyecto gana sobre lo personal. Los de `~/.claude/agents` valen sin copiarlos.
pub fn list(home: &Path, cwd: &Path) -> Vec<Agent> {
    let mut found = vec![];
    for root in roots(home, cwd) {
        read_dir(&root.join(".kravn/agents"), &mut found);
        read_dir(&root.join(".claude/agents"), &mut found);
    }
    let mut seen = HashSet::new();
    found.retain(|a: &Agent| seen.insert(a.name.clone()));
    found
}

/// Uno de los del usuario o, como `complemento:agente`, uno que trae un complemento de Claude Code.
pub fn find(home: &Path, cwd: &Path, name: &str) -> Option<Agent> {
    let Some((plugin, own)) = name.split_once(':') else { return list(home, cwd).into_iter().find(|a| a.name == name) };
    let root = crate::skills::plugin(home, plugin)?;
    let mut found = vec![];
    for path in entries(&root.join("agents")).into_iter().filter(|p| p.extension().is_some_and(|e| e == "md")) {
        // Sin pasar por `from_claude`: importa si el modelo venía sin proveedor.
        found.extend(std::fs::read_to_string(&path).ok().and_then(|t| parse(&t, path)));
    }
    let mut agent = found.into_iter().find(|a| a.name == own)?;
    agent.prompt = agent.prompt.replace("${CLAUDE_PLUGIN_ROOT}", &root.to_string_lossy());
    agent.name = name.into();
    Some(agent)
}

fn read_dir(dir: &Path, out: &mut Vec<Agent>) {
    for path in entries(dir) {
        if path.is_dir() {
            if !path.is_symlink() {
                read_dir(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "md") {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            out.extend(parse(&from_claude(&text), path));
        }
    }
}

fn parse(text: &str, path: PathBuf) -> Option<Agent> {
    let (head, body) = split(text);
    let get = |k: &str| field(head, k).filter(|v| !v.is_empty());
    let model_text = get("model").unwrap_or_else(|| "inherit".into());
    Some(Agent {
        name: get("name").unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned()),
        // Sin descripción nadie sabría cuándo usarlo.
        description: get("description")?,
        prompt: body.trim().into(),
        model: model(&model_text),
        model_text,
        effort: get("effort"),
        tools: get("tools").map(|t| items(&t)),
        head: head.into(),
        path,
    })
}

/// "Read, Bash" o una lista de YAML, que llega como "- Read - Bash".
fn items(text: &str) -> Vec<String> {
    let text = text.trim_matches(['[', ']']).replace("- ", ",");
    text.split(',').map(|t| t.trim().trim_matches(['"', '\'']).to_string()).filter(|t| !t.is_empty()).collect()
}

/// "sonnet" → "claude/sonnet", "gpt-6.1-terra" → "openai/gpt-6.1-terra", "algo:9b" → "ollama/algo:9b".
fn qualify(name: &str) -> String {
    let name = name.trim();
    let is_claude = matches!(name, "sonnet" | "opus" | "haiku" | "fable" | "opusplan") || name.starts_with("claude-");
    match name.split_once('/') {
        _ if name.is_empty() || name == "inherit" => "inherit".into(),
        Some(("claude" | "openai" | "ollama" | "gemini", _)) => name.into(),
        Some(("anthropic", m)) => format!("claude/{m}"),
        Some(("codex" | "gpt", m)) => format!("openai/{m}"),
        Some(("antigravity" | "google", m)) => format!("gemini/{m}"),
        None if name.starts_with("gemini-") => format!("gemini/{name}"),
        None if is_claude || name.starts_with("sonnet[") || name.starts_with("opus[") => format!("claude/{name}"),
        None if name.starts_with("gpt-") => format!("openai/{name}"),
        _ if name.contains(':') => format!("ollama/{name}"),
        _ => name.into(),
    }
}

pub(crate) fn model(text: &str) -> Model {
    let text = qualify(text);
    match text.split_once('/') {
        _ if text == "inherit" => Model::Inherit,
        Some(("claude", m)) => Model::Named(ProviderId::Claude, m.into()),
        Some(("openai", m)) => Model::Named(ProviderId::Codex, m.into()),
        Some(("gemini", m)) => Model::Named(ProviderId::Antigravity, m.into()),
        Some(("ollama", m)) => Model::Named(ProviderId::Ollama, m.into()),
        _ => Model::Unknown(text),
    }
}

/// Agrega el proveedor al modelo y deja todo lo demás igual.
pub fn from_claude(text: &str) -> String {
    let (head, body) = split(text);
    let Some(old) = head.lines().find(|l| l.starts_with("model:")) else { return text.into() };
    let value = field(old, "model").unwrap_or_default();
    let new = qualify(&value);
    if value.is_empty() || new == value {
        return text.into();
    }
    let start = text.len() - body.len();
    format!("{}{body}", text[..start].replacen(&format!("\n{old}"), &format!("\nmodel: {new}"), 1))
}

/// De un agente de Codex (`.toml`) al mismo formato.
pub fn from_codex(text: &str) -> Option<String> {
    let v = json!(text.parse::<toml::Table>().ok()?);
    let line = |k: &str| v[k].as_str().map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "));
    let mut out = format!("---\nname: {}\ndescription: {}\n", line("name")?, line("description").unwrap_or_default());
    if let Some(m) = line("model") {
        let m = if m.contains('/') || m.contains(':') { m } else { format!("openai/{m}") };
        out.push_str(&format!("model: {m}\n"));
    }
    if let Some(e) = line("model_reasoning_effort") {
        out.push_str(&format!("effort: {e}\n"));
    }
    if v["sandbox_mode"] == "read-only" {
        out.push_str("tools: Read, Grep, Glob\n");
    }
    Some(format!("{out}---\n{}", v["developer_instructions"].as_str().unwrap_or_default()))
}

impl Agent {
    /// Sin archivo: solo tiene el pedido.
    pub fn plain(name: &str, tools: Option<Vec<String>>) -> Self {
        Agent { name: name.into(), description: String::new(), prompt: String::new(), model: Model::Inherit, model_text: "inherit".into(), effort: None, tools, head: String::new(), path: PathBuf::new() }
    }

    /// No puede cambiar nada: ni archivos ni comandos.
    pub fn read_only(&self) -> bool {
        self.tools.as_ref().is_some_and(|t| !t.iter().any(|t| ["Write", "Edit", "MultiEdit", "NotebookEdit", "Bash"].iter().any(|w| t.starts_with(w))))
    }

    /// Claude Code ya lo tiene igual en `.claude/agents`: lo usa con todos sus campos.
    fn untouched(&self) -> bool {
        let own = crate::os::slashes(&self.path);
        if own.contains("/.claude/agents/") {
            return true;
        }
        let original = PathBuf::from(own.replacen("/.kravn/agents/", "/.claude/agents/", 1));
        let same = std::fs::read_to_string(original).map(|t| from_claude(&t));
        same.is_ok_and(|t| std::fs::read_to_string(&self.path).is_ok_and(|k| k == t))
    }

    fn for_claude(&self) -> Value {
        let mut v = Map::new();
        for key in ["tools", "disallowedTools", "permissionMode", "isolation", "memory", "effort"] {
            if let Some(x) = field(&self.head, key).filter(|x| !x.is_empty()) {
                v.insert(key.into(), if key.ends_with("ools") { json!(items(&x)) } else { json!(x) });
            }
        }
        if let Some(n) = field(&self.head, "maxTurns").and_then(|n| n.parse::<u64>().ok()) {
            v.insert("maxTurns".into(), json!(n));
        }
        if field(&self.head, "background").as_deref() == Some("true") {
            v.insert("background".into(), json!(true));
        }
        v.insert("description".into(), json!(self.description));
        v.insert("prompt".into(), json!(self.prompt));
        if let Model::Named(_, m) = &self.model {
            v.insert("model".into(), json!(m));
        }
        Value::Object(v)
    }
}

/// Reparto cuando la conversación es con Claude: los suyos los maneja Claude Code, como siempre.
#[derive(Debug, Clone, Default)]
pub struct Split {
    /// Para `--agents`.
    pub native: Option<String>,
    /// Los que Claude Code no debe usar con su propio modelo.
    pub blocked: Vec<String>,
    /// Los que corre Kravn.
    pub own: Vec<Agent>,
}

pub fn for_claude(all: Vec<Agent>) -> Split {
    let mut native = Map::new();
    let mut out = Split::default();
    for a in all {
        match a.model {
            Model::Inherit | Model::Named(ProviderId::Claude, _) => {
                if !a.untouched() {
                    native.insert(a.name.clone(), a.for_claude());
                }
            }
            _ => {
                out.blocked.push(a.name.clone());
                out.own.push(a);
            }
        }
    }
    out.native = (!native.is_empty()).then(|| Value::Object(native).to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn models_of_every_provider() {
        let named = |p, m: &str| Model::Named(p, m.into());
        for (text, expected) in [
            ("sonnet", named(ProviderId::Claude, "sonnet")),
            ("claude-opus-5-6", named(ProviderId::Claude, "claude-opus-5-6")),
            ("claude/haiku", named(ProviderId::Claude, "haiku")),
            ("openai/terra", named(ProviderId::Codex, "terra")),
            ("gpt-6.1-terra", named(ProviderId::Codex, "gpt-6.1-terra")),
            ("ollama/huihui_ai/qwen3.5-abliterated:9b", named(ProviderId::Ollama, "huihui_ai/qwen3.5-abliterated:9b")),
            ("huihui_ai/qwen3.5-abliterated:9b", named(ProviderId::Ollama, "huihui_ai/qwen3.5-abliterated:9b")),
            ("inherit", Model::Inherit),
            ("", Model::Inherit),
            ("gemini/pro", named(ProviderId::Antigravity, "pro")),
            ("gemini-4-pro", named(ProviderId::Antigravity, "gemini-4-pro")),
            ("mistral/x", Model::Unknown("mistral/x".into())),
        ] {
            assert_eq!(model(text), expected, "{text}");
        }
    }

    #[test]
    fn claude_keeps_its_agents_and_kravn_runs_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        let agent = |name: &str, model: &str| format!("---\nname: {name}\ndescription: d\nmodel: {model}\ntools: Read, Bash\nmaxTurns: 3\n---\nhacé");
        put(r, ".claude/agents/igual.md", &agent("igual", "sonnet"));
        put(r, ".kravn/agents/igual.md", &agent("igual", "claude/sonnet"));
        put(r, ".claude/agents/cambiado.md", &agent("cambiado", "sonnet"));
        put(r, ".kravn/agents/cambiado.md", &agent("cambiado", "ollama/a/b:9b"));
        put(r, ".kravn/agents/nuevo.md", &agent("nuevo", "claude/opus"));
        put(r, ".kravn/agents/lector.md", "---\nname: lector\ndescription: d\nmodel: openai/terra\ntools: Read, Grep\n---\nx");
        put(r, ".kravn/agents/sin.md", "---\nname: sin\n---\nx");
        let all = list(home.path(), r);
        assert_eq!(all.len(), 4);
        assert!(all.iter().find(|a| a.name == "lector").unwrap().read_only() && !all[0].read_only());
        let split = for_claude(all);
        assert_eq!(split.blocked, ["cambiado", "lector"]);
        let native: Value = serde_json::from_str(&split.native.unwrap()).unwrap();
        assert_eq!(native, json!({"nuevo": {"description": "d", "prompt": "hacé", "model": "opus", "tools": ["Read", "Bash"], "maxTurns": 3}}));
    }
}
