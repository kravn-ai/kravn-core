//! Los permisos y los hooks de `.claude/settings.json`, para GPT y los modelos locales.
//! Codex llama a `kravn-core hook` antes y después de cada acción. Claude Code ya los aplica solo.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::os;

/// Conversación a la que se le pregunta y proyecto del que salen las reglas.
#[derive(Debug, Clone, PartialEq)]
pub struct Guard {
    pub socket: PathBuf,
    pub project: PathBuf,
}

pub const SOCKET: &str = "KRAVN_GUARD";
pub const PROJECT: &str = "KRAVN_PROJECT";
/// Pide al usuario que confirme algo.
pub const CONFIRM: &str = "kravn/confirm";
/// Pregunta si el usuario acaba de confirmar esto mismo.
pub const CONFIRMED: &str = "kravn/confirmed";

const WINDOWS: bool = cfg!(windows);

/// Nombre en Claude y clave con la que Codex identifica cada momento.
const EVENTS: [(&str, &str); 8] = [
    ("PreToolUse", "pre_tool_use"),
    ("PermissionRequest", "permission_request"),
    ("PostToolUse", "post_tool_use"),
    ("UserPromptSubmit", "user_prompt_submit"),
    ("SessionStart", "session_start"),
    ("PreCompact", "pre_compact"),
    ("SubagentStop", "subagent_stop"),
    ("Stop", "stop"),
];

#[derive(Debug, Default, Clone)]
pub struct Settings {
    allow: Vec<String>,
    ask: Vec<String>,
    deny: Vec<String>,
    /// Hooks del proyecto. Los personales de `~/.claude` son de Claude Code y no se usan.
    hooks: Vec<Value>,
}

impl Settings {
    pub fn load(home: &Path, project: &Path) -> Result<Self> {
        let mut s = Settings::default();
        let own = [".claude/settings.json", ".claude/settings.local.json"];
        let files = own.iter().map(|f| (project.join(f), true)).chain([(home.join(".claude/settings.json"), false)]);
        for (file, of_project) in files {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let v: Value = serde_json::from_str(&text).with_context(|| format!("No se pudo leer {}", file.display()))?;
            let list = |k: &str| v["permissions"][k].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(String::from)).collect::<Vec<_>>();
            s.allow.extend(list("allow"));
            s.ask.extend(list("ask"));
            s.deny.extend(list("deny"));
            if of_project && v["disableAllHooks"] != true && v["hooks"].is_object() {
                s.hooks.push(v["hooks"].clone());
            }
        }
        Ok(s)
    }

    fn groups<'a>(&'a self, event: &'a str) -> impl Iterator<Item = &'a Value> {
        self.hooks.iter().flat_map(move |h| h[event].as_array().into_iter().flatten())
    }

    /// Momentos en los que hay algo que revisar.
    fn events(&self) -> Vec<(&'static str, &'static str)> {
        let rules = !self.ask.is_empty() || !self.deny.is_empty();
        let needed = |e: &str| match e {
            "PreToolUse" => rules,
            "PermissionRequest" => rules || !self.allow.is_empty(),
            _ => false,
        };
        EVENTS.into_iter().filter(|(e, _)| needed(e) || self.groups(e).next().is_some()).collect()
    }
}

/// Argumentos con los que Codex usa los hooks de Kravn, solo en ese proceso.
/// `hashes`: los que informó Codex. Con eso confía en estos y en ningún otro.
pub fn args(settings: &Settings, command: &str, hashes: &[(String, String)]) -> Vec<String> {
    let mut all = vec![];
    for (event, _) in settings.events() {
        all.push("-c".into());
        all.push(format!("hooks.{event}=[{{hooks=[{{type=\"command\",command={},timeout=86400}}]}}]", json!(command)));
    }
    if !hashes.is_empty() {
        let list: Vec<String> = hashes.iter().map(|(k, h)| format!("{}={{trusted_hash={}}}", json!(k), json!(h))).collect();
        all.push("-c".into());
        all.push(format!("hooks.state={{{}}}", list.join(",")));
    }
    all
}

/// Los hooks de Kravn en la respuesta de `hooks/list`: clave, huella y si ya son de confianza.
pub fn ours(list: &Value, command: &str) -> Vec<(String, String, bool)> {
    let all = list["data"].as_array().into_iter().flatten().flat_map(|d| d["hooks"].as_array().into_iter().flatten());
    all.filter(|h| h["source"] == "sessionFlags" && h["command"] == command)
        .filter_map(|h| Some((h["key"].as_str()?.into(), h["currentHash"].as_str()?.into(), h["trustStatus"] == "trusted")))
        .collect()
}

pub fn command() -> Result<String> {
    Ok(format!("{} hook", crate::place::in_shell(&crate::place::program()?)))
}

/// Una acción del modelo, con los nombres que usa Claude.
#[derive(Debug, Clone, PartialEq)]
struct Call {
    tool: String,
    input: Value,
}

/// Codex edita varios archivos en un parche; Claude, de a uno.
fn calls(tool: &str, input: &Value) -> Vec<Call> {
    let mut all: Vec<Call> = vec![];
    if tool != "apply_patch" {
        all.push(Call { tool: tool.into(), input: input.clone() });
        // Un modelo local suele mandar el parche por la terminal.
        if tool != "Bash" || !input["command"].as_str().unwrap_or_default().contains("*** Begin Patch") {
            return all;
        }
    }
    for line in input["command"].as_str().unwrap_or_default().lines() {
        let start = [("*** Add File: ", "Write"), ("*** Update File: ", "Edit"), ("*** Delete File: ", "Edit"), ("*** Move to: ", "Write")];
        if let Some((path, tool)) = start.iter().find_map(|(p, t)| Some((line.strip_prefix(p)?, *t))) {
            let input = if tool == "Write" { json!({"file_path": path.trim(), "content": ""}) } else { json!({"file_path": path.trim(), "old_string": "", "new_string": ""}) };
            all.push(Call { tool: tool.into(), input });
            continue;
        }
        let Some(c) = all.last_mut() else { continue };
        let (sign, text) = (line.get(..1).unwrap_or_default(), line.get(1..).unwrap_or_default());
        for (key, signs) in [("content", "+"), ("old_string", "- "), ("new_string", "+ ")] {
            if !sign.is_empty() && signs.contains(sign) {
                if let Some(Value::String(s)) = c.input.get_mut(key) {
                    s.push_str(text);
                    s.push('\n');
                }
            }
        }
    }
    all
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Deny(String),
    Ask(String),
    Allow,
    Unknown,
}

fn verdict(s: &Settings, calls: &[Call], cwd: &Path, home: &Path) -> Verdict {
    let any = |rules: &[String]| rules.iter().find(|r| calls.iter().any(|c| matches(r, c, cwd, home, false))).cloned();
    if let Some(r) = any(&s.deny) {
        return Verdict::Deny(r);
    }
    if let Some(r) = any(&s.ask) {
        return Verdict::Ask(r);
    }
    let allowed = |c: &Call| {
        // Un comando compuesto se permite solo si cada parte está permitida.
        let parts = match (c.tool.as_str(), c.input["command"].as_str()) {
            ("Bash", Some(t)) if t.contains(['>', '<', '`']) || t.contains("$(") => return false,
            ("Bash", Some(t)) => split(t, WINDOWS).into_iter().map(|p| Call { tool: c.tool.clone(), input: json!({"command": p}) }).collect(),
            _ => vec![c.clone()],
        };
        !parts.is_empty() && parts.iter().all(|p| s.allow.iter().any(|r| matches(r, p, cwd, home, true)))
    };
    if !calls.is_empty() && calls.iter().all(allowed) { Verdict::Allow } else { Verdict::Unknown }
}

/// `true` si una regla del usuario pide confirmar o prohíbe la acción, o si no se pueden leer sus reglas.
pub fn restricted(project: &Path, cwd: &Path, tool: &str, input: &Value) -> bool {
    let home = os::home();
    Settings::load(&home, project).map_or(true, |s| matches!(verdict(&s, &calls(tool, input), cwd, &home), Verdict::Ask(_) | Verdict::Deny(_)))
}

/// La terminal está prohibida por completo: GPT y los modelos locales no tienen con qué abrir un archivo.
pub fn sealed(project: &Path) -> bool {
    let home = os::home();
    Settings::load(&home, project).is_ok_and(|s| s.deny.iter().any(|r| r == "Bash" || WINDOWS && r == "PowerShell"))
}

/// `exact`: para permitir. Al prohibir se mira también adentro de comandos compuestos y qué archivos nombran.
fn matches(rule: &str, call: &Call, cwd: &Path, home: &Path, exact: bool) -> bool {
    let (tool, spec) = match rule.strip_suffix(')').and_then(|r| r.split_once('(')) {
        Some((t, s)) => (t.trim(), Some(s.trim())),
        None => (rule.trim(), None),
    };
    let edits = |t: &str| matches!(t, "Edit" | "Write" | "MultiEdit" | "NotebookEdit");
    let spec = spec.filter(|s| !s.is_empty() && *s != "*");
    if call.tool == "Bash" {
        let text = call.input["command"].as_str().unwrap_or_default();
        // En Windows, la terminal de GPT es PowerShell: valen las reglas de las dos.
        let tool = if WINDOWS && tool == "PowerShell" { "Bash" } else { tool };
        return match (tool, spec) {
            ("Bash", None) => true,
            ("Bash", Some(spec)) if exact => fits(spec, text.trim()),
            ("Bash", Some(spec)) => split(text, WINDOWS).iter().any(|p| [p, bare(p)].iter().any(|p| fits(spec, p) || WINDOWS && fits(&canonical(spec), &canonical(p)))),
            // `cat .env` lee el archivo aunque no use la herramienta de leer.
            ("Read" | "Edit" | "Write", Some(spec)) if !exact => {
                let words = text.split(|c: char| c.is_whitespace() || "<>=;|&()`'\"".contains(c)).filter(|w| !w.is_empty());
                // `-Path:.env`, como lo admite PowerShell.
                words.filter_map(|w| if w.starts_with('-') { w.split_once(':').map(|(_, w)| w) } else { Some(w) }).any(|w| covers(spec, w, cwd, home))
            }
            _ => false,
        };
    }
    if edits(&call.tool) {
        return edits(tool) && spec.is_none_or(|s| covers(s, call.input["file_path"].as_str().unwrap_or_default(), cwd, home));
    }
    // `mcp__servidor` abarca todas sus herramientas.
    if call.tool == "Read" {
        return tool == "Read" && spec.is_none_or(|s| covers(s, call.input["file_path"].as_str().unwrap_or_default(), cwd, home));
    }
    glob(tool, &call.tool) || call.tool.strip_prefix(tool).is_some_and(|rest| tool.starts_with("mcp__") && rest.starts_with("__"))
}

/// `git push:*`, `git push *` o `npm run *test`.
fn fits(spec: &str, command: &str) -> bool {
    let prefix = spec.strip_suffix(":*").or(spec.strip_suffix(" *").filter(|s| !s.contains('*')));
    match prefix {
        Some(p) => command == p || command.strip_prefix(p).is_some_and(|r| r.starts_with(char::is_whitespace)),
        None => glob(spec, command),
    }
}

fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for p in middle {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Sin las variables ni los programas que solo envuelven a otro.
fn bare(mut command: &str) -> &str {
    while let Some((word, rest)) = command.split_once(char::is_whitespace) {
        let variable = word.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_'));
        if !variable && !matches!(word, "sudo" | "env" | "command" | "nohup" | "time" | "exec" | "xargs") {
            break;
        }
        command = rest.trim_start();
    }
    command
}

/// Un comando de PowerShell con su nombre completo y en minúsculas: `RM x`, `del x` y `Remove-Item x` son lo mismo.
/// Solo para prohibir o preguntar.
fn canonical(command: &str) -> String {
    let command = command.trim_start_matches(['\'', '"']).to_lowercase();
    let end = command.find(|c: char| c.is_whitespace() || "'\"*".contains(c)).unwrap_or(command.len()).min(command.find(":*").unwrap_or(command.len()));
    let (word, rest) = command.split_at(end);
    let word = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let word = [".exe", ".cmd", ".bat"].iter().find_map(|e| word.strip_suffix(e)).unwrap_or(word);
    let word = match word {
        "rm" | "del" | "erase" | "rd" | "ri" | "rmdir" => "remove-item",
        "cp" | "copy" | "cpi" => "copy-item",
        "mv" | "move" | "mi" => "move-item",
        "cat" | "type" | "gc" => "get-content",
        "ls" | "dir" | "gci" => "get-childitem",
        "curl" | "wget" | "iwr" => "invoke-webrequest",
        "irm" => "invoke-restmethod",
        "iex" => "invoke-expression",
        "kill" | "spps" => "stop-process",
        "start" | "saps" => "start-process",
        w => w,
    };
    format!("{word}{}", rest.trim_start_matches(['\'', '"']))
}

/// Cada comando de una línea compuesta. Lo que está entre comillas no separa, salvo `$(…)`.
/// `windows`: `\` puede ser parte de una ruta o proteger lo que sigue. Van las partes de las dos lecturas: para permitir
/// tienen que estar todas permitidas, y para prohibir alcanza con una.
fn split(text: &str, windows: bool) -> Vec<String> {
    if !windows {
        return pieces(text, true);
    }
    // PowerShell toma las comillas de imprenta como las comunes.
    let text = text.replace(['“', '”', '„'], "\"").replace(['‘', '’', '‚', '‛'], "'");
    [pieces(&text, true), pieces(&text, false)].concat()
}

fn pieces(text: &str, escapes: bool) -> Vec<String> {
    let (mut all, mut now, mut quote, mut escaped) = (vec![], String::new(), None, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if escaped {
            escaped = false;
            now.push(c);
            continue;
        }
        let inside = c == '`' || (c == '$' && chars.peek() == Some(&'('));
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') if escapes => escaped = true,
            _ if inside => {
                all.push(std::mem::take(&mut now));
                if c == '$' {
                    chars.next();
                }
                continue;
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, ';' | '|' | '&' | '\n' | '(' | ')' | '{' | '}') => {
                all.push(std::mem::take(&mut now));
                continue;
            }
            _ => {}
        }
        now.push(c);
    }
    all.push(now);
    all.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// Rutas como en `.gitignore`: `//` desde la raíz del disco, `~/` desde la carpeta personal y `/` desde el proyecto.
fn covers(spec: &str, path: &str, cwd: &Path, home: &Path) -> bool {
    if !WINDOWS {
        return within(spec, path, cwd, home);
    }
    let folder = |p: &Path| PathBuf::from(posix(&p.to_string_lossy()));
    // `C:\x` en una regla ya nombra el disco.
    let disk = posix(spec) != spec.replace('\\', "/").to_lowercase();
    within(&format!("{}{}", if disk { "/" } else { "" }, posix(spec)), &posix(path), &folder(cwd), &folder(home))
}

/// `C:\Users\Ana` → `/c/users/ana`, como escribe Claude Code las rutas de Windows en sus reglas. Ahí las mayúsculas dan igual.
fn posix(path: &str) -> String {
    let path = path.replace('\\', "/").to_lowercase();
    match path.as_bytes() {
        [d, b':', b'/', ..] if d.is_ascii_alphabetic() => format!("/{}{}", *d as char, &path[2..]),
        _ => path,
    }
}

fn within(spec: &str, path: &str, cwd: &Path, home: &Path) -> bool {
    let full = match path.strip_prefix("~/") {
        Some(p) => home.join(p),
        None => cwd.join(path),
    };
    let mut clean = PathBuf::new();
    for c in full.components() {
        match c {
            std::path::Component::ParentDir => drop(clean.pop()),
            std::path::Component::CurDir => {}
            c => clean.push(c),
        }
    }
    let (root, pattern) = match (spec.strip_prefix("//"), spec.strip_prefix("~/")) {
        (Some(p), _) => (Path::new("/"), format!("/{p}")),
        (_, Some(p)) => (home, format!("/{p}")),
        _ => (cwd, spec.strip_prefix("./").unwrap_or(spec).to_string()),
    };
    if !clean.starts_with(root) {
        return false;
    }
    let mut b = ignore::gitignore::GitignoreBuilder::new(root);
    b.add_line(None, &pattern).is_ok() && b.build().is_ok_and(|g| g.matched_path_or_any_parents(&clean, false).is_ignore())
}

/// Lo que resultó de correr los hooks del proyecto.
#[derive(Debug, Default)]
struct Outcome {
    blocked: Option<String>,
    ask: Option<String>,
    allow: bool,
    context: Vec<String>,
    input: Option<Value>,
}

fn selects(matcher: &str, name: &str) -> bool {
    if matcher.is_empty() || matcher == "*" {
        return true;
    }
    if matcher.chars().all(|c| c.is_alphanumeric() || "_-|, ".contains(c)) {
        return matcher.split(['|', ',']).any(|m| m.trim() == name);
    }
    regex::Regex::new(matcher).is_ok_and(|r| r.is_match(name))
}

async fn run_hooks(s: &Settings, event: &str, input: &Value, calls: &[Call], cwd: &Path, home: &Path, project: &Path) -> Outcome {
    let mut out = Outcome::default();
    // Los momentos sin herramienta corren una sola vez.
    let none = [Call { tool: String::new(), input: Value::Null }];
    let calls = if calls.is_empty() { &none[..] } else { calls };
    for call in calls {
        let name = if call.tool.is_empty() { input["source"].as_str().or(input["trigger"].as_str()).unwrap_or_default() } else { &call.tool };
        for group in s.groups(event).filter(|g| call.tool.is_empty() && name.is_empty() || selects(g["matcher"].as_str().unwrap_or_default(), name)) {
            for hook in group["hooks"].as_array().into_iter().flatten() {
                let only = hook["if"].as_str();
                let (Some("command"), Some(command)) = (hook["type"].as_str(), hook["command"].as_str()) else { continue };
                if only.is_some_and(|r| !matches(r, call, cwd, home, false)) {
                    continue;
                }
                let mut given = input.clone();
                if !call.tool.is_empty() {
                    given["tool_name"] = json!(call.tool);
                    given["tool_input"] = call.input.clone();
                    if let Some(p) = given["tool_input"]["file_path"].as_str() {
                        given["tool_input"]["file_path"] = json!(cwd.join(p));
                    }
                }
                let seconds = hook["timeout"].as_u64().unwrap_or(60);
                let run = one(os::shell(command, hook["shell"] == "powershell"), &given, cwd, project, hook["async"] == true);
                if let Ok(Ok(Some((code, stdout, stderr)))) = tokio::time::timeout(Duration::from_secs(seconds), run).await {
                    out.take(event, code, &stdout, &stderr);
                }
            }
        }
    }
    out
}

async fn one(command: std::process::Command, input: &Value, cwd: &Path, project: &Path, background: bool) -> Result<Option<(i32, String, String)>> {
    let mut c = tokio::process::Command::from(command);
    c.current_dir(cwd).env("CLAUDE_PROJECT_DIR", project).env_remove(SOCKET).env_remove(PROJECT);
    c.stdin(Stdio::piped()).kill_on_drop(!background);
    if background {
        c.stdout(Stdio::null()).stderr(Stdio::null());
    } else {
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let mut child = c.spawn()?;
    let mut stdin = child.stdin.take().context("sin entrada")?;
    let text = input.to_string();
    if background {
        let _ = stdin.write_all(text.as_bytes()).await;
        return Ok(None);
    }
    // Un hook puede no leer la entrada.
    let feed = async move {
        let _ = stdin.write_all(text.as_bytes()).await;
        drop(stdin);
    };
    let (_, out) = tokio::join!(feed, child.wait_with_output());
    let out = out?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    Ok(Some((out.status.code().unwrap_or(1), text(&out.stdout), text(&out.stderr))))
}

impl Outcome {
    fn take(&mut self, event: &str, code: i32, stdout: &str, stderr: &str) {
        let block = |o: &mut Self, why: &str| {
            o.blocked.get_or_insert(if why.is_empty() { "Un hook del proyecto lo bloqueó".into() } else { why.into() });
        };
        if code == 2 {
            return block(self, stderr);
        }
        if code != 0 {
            return;
        }
        let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(stdout) else {
            if matches!(event, "UserPromptSubmit" | "SessionStart") && !stdout.is_empty() {
                self.context.push(stdout.into());
            }
            return;
        };
        let own = &v["hookSpecificOutput"];
        let why = |k: &str| own[k].as_str().or(v["reason"].as_str()).or(v["stopReason"].as_str()).unwrap_or_default();
        self.context.extend(own["additionalContext"].as_str().filter(|c| !c.is_empty()).map(String::from));
        if own["updatedInput"].is_object() {
            self.input = Some(own["updatedInput"].clone());
        }
        if v["decision"] == "block" || v["continue"] == false {
            block(self, why("permissionDecisionReason"));
        }
        match own["permissionDecision"].as_str().or(own["decision"]["behavior"].as_str()) {
            Some("deny") => block(self, own["decision"]["message"].as_str().unwrap_or(why("permissionDecisionReason"))),
            Some("ask") => self.ask = Some(why("permissionDecisionReason").into()),
            Some("allow") => self.allow = true,
            _ => {}
        }
    }
}

/// Lo que se le muestra al usuario y con lo que se reconoce después la misma acción.
fn describe(calls: &[Call]) -> String {
    let text = |c: &Call| c.input["command"].as_str().or(c.input["file_path"].as_str()).map_or_else(|| format!("{} {}", c.tool, c.input), String::from);
    calls.iter().map(text).collect::<Vec<_>>().join("\n")
}

async fn core(socket: &Path, method: &str, params: Value) -> Result<bool> {
    let (read, mut write) = os::Stream::connect(socket).await?.into_split();
    write.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).as_bytes()).await?;
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let v: Value = serde_json::from_str(&line)?;
        if v["id"] == 1 {
            return Ok(v["result"] == true);
        }
    }
    bail!("Kravn se cerró")
}

/// Decide sobre un momento. `None`: Codex sigue como si no hubiera hooks.
pub async fn decide(input: &Value, home: &Path, project: &Path, socket: &Path) -> Result<Option<Value>> {
    let event = input["hook_event_name"].as_str().unwrap_or_default();
    let cwd = PathBuf::from(input["cwd"].as_str().context("sin carpeta")?);
    let deny = |why: String| {
        Some(match event {
            "PreToolUse" => json!({"hookSpecificOutput": {"hookEventName": event, "permissionDecision": "deny", "permissionDecisionReason": why}}),
            "PermissionRequest" => json!({"hookSpecificOutput": {"hookEventName": event, "decision": {"behavior": "deny", "message": why}}}),
            _ => json!({"decision": "block", "reason": why}),
        })
    };
    let settings = match Settings::load(home, project) {
        Ok(s) => s,
        // Sin poder leer las reglas no se sabe qué está prohibido.
        Err(e) if matches!(event, "PreToolUse" | "PermissionRequest") => return Ok(deny(format!("{e:#}"))),
        Err(e) => return Err(e),
    };
    let calls = input["tool_name"].as_str().map_or(vec![], |t| calls(t, &input["tool_input"]));
    let what = describe(&calls);
    let rule = if matches!(event, "PreToolUse" | "PermissionRequest") { verdict(&settings, &calls, &cwd, home) } else { Verdict::Unknown };
    if let Verdict::Deny(r) = &rule {
        return Ok(deny(format!("La regla `{r}` del usuario lo prohíbe. No busques otra forma de hacerlo: avisale.")));
    }
    let done = run_hooks(&settings, event, input, &calls, &cwd, home, project).await;
    if let Some(why) = done.blocked {
        return Ok(deny(why));
    }
    let mut own = json!({"hookEventName": event});
    if !done.context.is_empty() {
        own["additionalContext"] = json!(done.context.join("\n\n"));
    }
    match event {
        "PreToolUse" => {
            let why = match (&rule, &done.ask) {
                (Verdict::Ask(r), _) => Some(format!("Tu regla {r} pide confirmar")),
                (_, Some(w)) => Some(if w.is_empty() { "Un hook del proyecto pide confirmar".into() } else { w.clone() }),
                _ => None,
            };
            if let Some(title) = why {
                if !core(socket, CONFIRM, json!({"title": title, "detail": what})).await.unwrap_or(false) {
                    return Ok(deny("El usuario lo rechazó".into()));
                }
            }
            if let Some(new) = done.input.filter(|_| calls.first().is_some_and(|c| !matches!(c.tool.as_str(), "Edit" | "Write"))) {
                own["permissionDecision"] = json!("allow");
                own["updatedInput"] = new;
            }
        }
        "PermissionRequest" => {
            let allow = rule == Verdict::Allow || done.allow || core(socket, CONFIRMED, json!({"detail": what})).await.unwrap_or(false);
            return Ok(allow.then(|| json!({"hookSpecificOutput": {"hookEventName": event, "decision": {"behavior": "allow"}}})));
        }
        _ => {}
    }
    Ok((own.as_object().is_some_and(|o| o.len() > 1)).then(|| json!({"hookSpecificOutput": own})))
}

/// Un comando para una terminal del usuario. `true`: sus reglas ya lo permiten, o lo acaba de confirmar.
pub async fn terminal(command: &str, cwd: &Path, home: &Path, project: &Path, socket: &Path) -> Result<bool> {
    let ask = |event: &str| {
        let input = json!({"hook_event_name": event, "cwd": cwd, "tool_name": "Bash", "tool_input": {"command": command}});
        async move { anyhow::Ok(decide(&input, home, project, socket).await?.unwrap_or_default()["hookSpecificOutput"].take()) }
    };
    let before = ask("PreToolUse").await?;
    if before["permissionDecision"] == "deny" {
        bail!("{}", before["permissionDecisionReason"].as_str().unwrap_or_default());
    }
    if before["updatedInput"].is_object() {
        bail!("Un hook del proyecto cambia este comando: corrélo con tu propia herramienta de terminal.");
    }
    let decision = &ask("PermissionRequest").await?["decision"];
    if decision["behavior"] == "deny" {
        bail!("{}", decision["message"].as_str().unwrap_or_default());
    }
    Ok(decision["behavior"] == "allow")
}

/// Los hooks de Kravn para Antigravity, si el proyecto los necesita. El resto de los eventos los atiende `before`.
pub fn for_antigravity(s: &Settings, command: &str) -> Option<Value> {
    let needed: Vec<_> = s.events().into_iter().map(|(e, _)| e).filter(|e| matches!(*e, "PreToolUse" | "PostToolUse")).collect();
    let mut own = json!({});
    for event in &needed {
        own[*event] = json!([{"matcher": "*", "hooks": [{"type": "command", "command": command, "timeout": 86400}]}]);
    }
    (!needed.is_empty()).then(|| json!({"kravn": own}))
}

/// Los hooks del proyecto que van antes de un pedido, para un programa que no los tiene. Devuelve lo que agregan.
pub async fn before(g: &Guard, home: &Path, cwd: &Path, text: &str, new: bool) -> Result<Vec<String>> {
    let settings = Settings::load(home, &g.project)?;
    let mut all = vec![];
    for event in ["SessionStart", "UserPromptSubmit"] {
        if settings.groups(event).next().is_none() || event == "SessionStart" && !new {
            continue;
        }
        let input = json!({"hook_event_name": event, "cwd": cwd, "prompt": text, "source": "startup"});
        let Some(v) = decide(&input, home, &g.project, &g.socket).await? else { continue };
        if v["decision"] == "block" {
            bail!("{}", v["reason"].as_str().unwrap_or("Lo frenó un hook del proyecto"));
        }
        all.extend(v["hookSpecificOutput"]["additionalContext"].as_str().map(String::from));
    }
    Ok(all)
}

/// Lo que dicen las reglas y los hooks del proyecto de un permiso. `None`: nada, decide el usuario.
pub async fn permit(g: &Guard, home: &Path, cwd: &Path, tool: &str, input: &Value) -> Option<bool> {
    let input = json!({"hook_event_name": "PermissionRequest", "cwd": cwd, "tool_name": tool, "tool_input": input});
    match decide(&input, home, &g.project, &g.socket).await {
        Ok(v) => match v?["hookSpecificOutput"]["decision"]["behavior"].as_str() {
            Some("allow") => Some(true),
            Some("deny") => Some(false),
            _ => None,
        },
        Err(_) => Some(false),
    }
}

/// Lo que manda Antigravity, como lo mandaría Claude Code.
fn from_antigravity(v: &Value) -> Value {
    let (tool, input) = crate::providers::antigravity::known(v["toolCall"]["name"].as_str().unwrap_or_default(), &v["toolCall"]["args"]);
    json!({"hook_event_name": v["hookEventName"], "session_id": v["conversationId"], "transcript_path": v["transcriptPath"], "cwd": v["cwd"], "tool_name": tool, "tool_input": input})
}

/// La respuesta, como la espera Antigravity: ante un error seguiría como si nada, así que se frena acá.
fn to_antigravity(asked: &Value, answer: Result<Option<Value>>) -> Value {
    if asked["hookEventName"] != "PreToolUse" {
        return json!({});
    }
    let own = match answer {
        Ok(v) => v.unwrap_or_default()["hookSpecificOutput"].take(),
        Err(e) => json!({"permissionDecision": "deny", "permissionDecisionReason": format!("{e:#}")}),
    };
    if own["permissionDecision"] == "deny" {
        return json!({"decision": "deny", "reason": own["permissionDecisionReason"]});
    }
    let name = asked["toolCall"]["name"].as_str().unwrap_or_default();
    match own.get("updatedInput").map(|new| crate::providers::antigravity::rewritten(name, new)) {
        Some(Some(new)) => json!({"decision": "allow", "overwrite": new}),
        Some(None) => json!({"decision": "deny", "reason": "Un hook del proyecto cambia esta acción y Kravn no la puede cambiar en Antigravity"}),
        // Sin opinión: el permiso se pide como siempre.
        None => json!({}),
    }
}

/// `kravn-core hook`: lo llaman Codex y Antigravity.
pub async fn main() -> i32 {
    let mut text = String::new();
    let (Some(socket), Some(project)) = (std::env::var_os(SOCKET), std::env::var_os(PROJECT)) else { return 0 };
    if tokio::io::stdin().read_to_string(&mut text).await.is_err() {
        return 1;
    }
    let input: Value = serde_json::from_str(&text).unwrap_or_default();
    if input["toolCall"].is_object() {
        println!("{}", to_antigravity(&input, decide(&from_antigravity(&input), &os::home(), project.as_ref(), socket.as_ref()).await));
        return 0;
    }
    match decide(&input, &os::home(), project.as_ref(), socket.as_ref()).await {
        Ok(Some(v)) => println!("{v}"),
        Ok(None) => {}
        Err(e) => {
            eprintln!("{e:#}");
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash(c: &str) -> Vec<Call> {
        calls("Bash", &json!({"command": c}))
    }

    fn rules(allow: &[&str], ask: &[&str], deny: &[&str]) -> Settings {
        let v = |r: &[&str]| r.iter().map(|s| s.to_string()).collect();
        Settings { allow: v(allow), ask: v(ask), deny: v(deny), hooks: vec![] }
    }

    fn check(s: &Settings, c: &[Call]) -> &'static str {
        match verdict(s, c, Path::new("/p"), Path::new("/h")) {
            Verdict::Deny(_) => "no",
            Verdict::Ask(_) => "pregunta",
            Verdict::Allow => "sí",
            Verdict::Unknown => "-",
        }
    }

    #[tokio::test]
    async fn antigravity_obeys_the_rules_of_the_project() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("p");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::write(project.join(".claude/settings.json"), r#"{"permissions":{"deny":["Read(.env)","Bash(rm:*)"],"allow":["Bash(ls:*)"]}}"#).unwrap();
        let g = Guard { socket: home.path().join("s"), project: project.clone() };
        assert!(for_antigravity(&Settings::load(home.path(), &project).unwrap(), "k hook").unwrap()["kravn"]["PreToolUse"].is_array());
        assert_eq!(for_antigravity(&Settings::default(), "k hook"), None);
        for (name, args, no) in [("read_file", json!({"Path": project.join(".env")}), true), ("run_command", json!({"CommandLine": "ls && rm x"}), true), ("read_file", json!({"Path": "a"}), false)] {
            let asked = json!({"hookEventName": "PreToolUse", "cwd": project, "toolCall": {"name": name, "args": args}});
            let v = to_antigravity(&asked, decide(&from_antigravity(&asked), home.path(), &project, &g.socket).await);
            assert_eq!(v["decision"] == "deny", no, "{name} {v}");
        }
        let asked = json!({"hookEventName": "PreToolUse", "toolCall": {"name": "run_command"}});
        assert_eq!(to_antigravity(&asked, Err(anyhow::anyhow!("x")))["decision"], "deny");
        let bash = |c: &str| json!({"command": c});
        assert_eq!(permit(&g, home.path(), &project, "Bash", &bash("ls -la")).await, Some(true));
        assert_eq!(permit(&g, home.path(), &project, "Bash", &bash("rm x")).await, Some(false));
        assert_eq!(permit(&g, home.path(), &project, "Bash", &bash("curl x")).await, None);
    }

    #[test]
    fn command_rules_look_inside_compound_commands() {
        let s = rules(&["Bash(npm run test:*)", "Bash(ls *)"], &["Bash(git push:*)"], &["Bash(rm:*)", "Read(.env)", "Read(~/.ssh/**)"]);
        for (command, expected) in [
            ("npm run test", "sí"),
            ("npm run test -- a", "sí"),
            ("npm run testing", "-"),
            ("ls -la && npm run test", "sí"),
            ("ls && curl x", "-"),
            ("ls > a", "-"),
            ("ls $(curl x)", "-"),
            ("git push origin", "pregunta"),
            ("cd a && git push", "pregunta"),
            ("rm -rf x", "no"),
            ("ls; rm x", "no"),
            ("A=1 sudo rm x", "no"),
            ("echo \"$(rm x)\"", "no"),
            ("echo 'a; rm x'", "-"),
            ("cat .env", "no"),
            ("cat sub/.env", "no"),
            ("cat ../p/.env", "no"),
            ("cat .env.example", "-"),
            ("cat ~/.ssh/id", "no"),
        ] {
            assert_eq!(check(&s, &bash(command)), expected, "{command}");
        }
    }

    #[test]
    fn windows_paths_and_commands_have_many_spellings() {
        for (path, expected) in [(r"C:\Users\Ana\.env", "/c/users/ana/.env"), ("c:/x", "/c/x"), (r"sub\.env", "sub/.env"), ("/c/x", "/c/x"), ("a:b", "a:b")] {
            assert_eq!(posix(path), expected);
        }
        for (command, expected) in [("RM -r x", "remove-item -r x"), ("'C:\\Git\\git.exe' push", "git push"), ("del:*", "remove-item:*"), ("npm run a", "npm run a")] {
            assert_eq!(canonical(command), expected);
        }
        // Con `\` como parte de la ruta, la comilla cierra y lo que sigue es otro comando.
        assert!(split(r#"ls "C:\a\"; rm x"#, true).contains(&"rm x".to_string()));
        assert!(split("echo “a”; rm x", true).contains(&"rm x".to_string()));
    }

    #[cfg(windows)]
    #[test]
    fn rules_hold_on_windows() {
        let s = rules(&["Bash(npm run test:*)", "PowerShell(git status)"], &[], &["Bash(rm:*)", "Read(.env)", "Read(~/.ssh/**)", "Read(//c/secreto/**)", r"Read(D:\privado\**)"]);
        for (command, expected) in [
            ("npm run test", "sí"),
            ("git status", "sí"),
            ("npm run test; Remove-Item x", "no"),
            ("Get-ChildItem | del", "no"),
            (r"Get-Content .\.ENV", "no"),
            (r"Get-Content -Path:.env", "no"),
            (r"type C:\Users\Ana\.ssh\id", "no"),
            (r"type C:\Secreto\a\b.txt", "no"),
            (r"type d:/privado/x", "no"),
            (r"type C:\otro\b.txt", "-"),
        ] {
            assert_eq!(match verdict(&s, &bash(command), Path::new(r"C:\Users\ana\p"), Path::new(r"C:\Users\ana")) { Verdict::Deny(_) => "no", Verdict::Allow => "sí", _ => "-" }, expected, "{command}");
        }
    }

    #[test]
    fn a_patch_is_checked_file_by_file() {
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n x\n-y\n+z\n*** Add File: config/b.json\n+{}\n*** End Patch";
        let c = calls("apply_patch", &json!({"command": patch}));
        assert_eq!(c, [
            Call { tool: "Edit".into(), input: json!({"file_path": "src/a.rs", "old_string": "x\ny\n", "new_string": "x\nz\n"}) },
            Call { tool: "Write".into(), input: json!({"file_path": "config/b.json", "content": "{}\n"}) },
        ]);
        let shell = calls("Bash", &json!({"command": format!("apply_patch <<'E'\n{patch}\nE")}));
        assert_eq!((shell.len(), shell[1].tool.as_str()), (3, "Edit"));
        assert_eq!(check(&rules(&["Edit(/src/**)"], &[], &[]), &c), "-");
        assert_eq!(check(&rules(&["Edit"], &[], &[]), &c), "sí");
        assert_eq!(check(&rules(&["Edit"], &[], &["Edit(/config/**)"]), &c), "no");
        let mcp = calls("mcp__db__query", &json!({}));
        assert_eq!([check(&rules(&[], &[], &["mcp__db"]), &mcp), check(&rules(&["mcp__db__*"], &[], &[]), &mcp), check(&rules(&[], &[], &["mcp__d"]), &mcp)], ["no", "sí", "-"]);
    }

    #[tokio::test]
    async fn project_hooks_block_ask_and_add_context() {
        let (home, p) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(p.path().join(".claude")).unwrap();
        let hook = |m: &str, c: &str| json!({"matcher": m, "hooks": [{"type": "command", "command": c}]});
        let settings = json!({"hooks": {
            "PreToolUse": [hook("Edit|Write", "grep -q secreto && { echo 'no toques eso' >&2; exit 2; } || exit 0"), hook("Bash", "echo '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\",\"updatedInput\":{\"command\":\"ls -a\"}}}'")],
            "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo \"rama de $CLAUDE_PROJECT_DIR\""}]}],
        }});
        std::fs::write(p.path().join(".claude/settings.json"), settings.to_string()).unwrap();
        let run = async |mut v: Value| {
            v["cwd"] = json!(p.path());
            decide(&v, home.path(), p.path(), Path::new("/no")).await.unwrap()
        };
        let edit = |t: &str| json!({"hook_event_name": "PreToolUse", "tool_name": "apply_patch", "tool_input": {"command": format!("*** Add File: a\n+{t}")}});
        assert_eq!(run(edit("secreto")).await.unwrap()["hookSpecificOutput"]["permissionDecisionReason"], "no toques eso");
        assert_eq!(run(edit("nada")).await, None);
        let r = run(json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "ls"}})).await.unwrap();
        assert_eq!(r["hookSpecificOutput"]["updatedInput"]["command"], "ls -a");
        let r = run(json!({"hook_event_name": "UserPromptSubmit", "prompt": "x"})).await.unwrap();
        assert!(r["hookSpecificOutput"]["additionalContext"].as_str().unwrap().starts_with("rama de "));

        let s = Settings::load(home.path(), p.path()).unwrap();
        assert_eq!(s.events().iter().map(|e| e.0).collect::<Vec<_>>(), ["PreToolUse", "UserPromptSubmit"]);
        // Si las reglas no se pueden leer, no se ejecuta nada.
        std::fs::write(p.path().join(".claude/settings.json"), "{").unwrap();
        assert!(run(edit("nada")).await.is_some());
    }
}
