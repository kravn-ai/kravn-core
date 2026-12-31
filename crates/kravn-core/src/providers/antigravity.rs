//! Conector para `agy acp`, la forma oficial de usar Antigravity desde otro programa (Agent Client Protocol).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use kravn_protocol::{Choice, Decision, Event, Mode, Proposed, ProviderId, Question, Task, TaskStatus};
use serde_json::{json, Map, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::{claude::describe, claude::COMMAND, Changed, Events, Helper, Session, Turn};
use crate::guard::{self, Guard};
use crate::process::JsonProcess;

const STYLE: &str = "\n# En Kravn\n\nEl usuario lee solo esta conversación: no ve los archivos que guardás en tu carpeta de Antigravity. No crees ahí resúmenes como `walkthrough.md`: contá el resultado en tu respuesta.\n";

pub struct Antigravity {
    bin: PathBuf,
    home: PathBuf,
    events: Events,
    conn: Option<Conn>,
    /// Sobrevive a un reinicio para retomar la conversación.
    session: Session,
}

struct Conn {
    proc: JsonProcess,
    shared: Arc<Mutex<Shared>>,
    next_id: u64,
    /// Los servidores MCP se eligen al abrir: para agregar este hay que volver a empezar.
    computer: bool,
    /// Lo último que se eligió, para no repetirlo en cada pedido.
    chosen: HashMap<&'static str, String>,
    /// Los hooks de Kravn, en una carpeta propia: no se escribe en el proyecto ni en la configuración del usuario.
    _hooks: Option<tempfile::TempDir>,
}

#[derive(Default)]
struct Shared {
    chat: String,
    alive: bool,
    busy: bool,
    mode: Mode,
    cwd: PathBuf,
    guard: Option<Guard>,
    waiters: HashMap<u64, oneshot::Sender<Value>>,
    /// El pedido en curso. Un mensaje a mitad de la respuesta es otro pedido, que reemplaza a este.
    last: u64,
    pending: HashMap<String, Pending>,
    /// Acciones empezadas.
    open: HashSet<String>,
    /// El mensaje que está escribiendo. Dos seguidos son párrafos distintos.
    message: Option<String>,
    compacting: Option<String>,
    helpers: Vec<Assistant>,
}

/// Un agente que abrió el modelo, con la conversación en la que trabaja apenas se sabe cuál es.
struct Assistant {
    call: String,
    thread: Option<String>,
    show: Helper,
}

enum Pending {
    Permission { rpc: Value, allow: Value, deny: Value, edit: bool, restricted: bool },
    Question { rpc: Value, fields: Map<String, Value> },
}

/// Falta iniciar sesión.
#[derive(Debug)]
struct NoAccount;

impl std::fmt::Display for NoAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Falta iniciar sesión en Antigravity")
    }
}

impl std::error::Error for NoAccount {}

impl Antigravity {
    pub fn new(bin: PathBuf, home: PathBuf, events: Events, session: Session) -> Self {
        Antigravity { bin, home, events, conn: None, session }
    }

    pub async fn send(&mut self, turn: Turn) -> Result<()> {
        match self.begin(&turn).await {
            Err(e) if e.is::<NoAccount>() => {
                self.conn = None;
                let _ = self.events.send(Event::SignedOut { chat: turn.chat.clone(), provider: ProviderId::Antigravity });
                let _ = self.events.send(Event::Done { chat: turn.chat });
                Ok(())
            }
            r => r,
        }
    }

    async fn begin(&mut self, turn: &Turn) -> Result<()> {
        let mut new = false;
        let alive = self.conn.as_ref().is_some_and(|c| { let s = c.shared.lock().unwrap(); s.alive && (s.busy || c.computer == turn.context.computer()) });
        if !alive {
            self.conn = None;
            new = self.connect(turn).await?;
        }
        let session = self.session.lock().unwrap().clone().context("sin conversación")?;
        let conn = self.conn.as_mut().context("sin conexión")?;
        if conn.shared.lock().unwrap().busy {
            bail!("Todavía hay una respuesta en curso");
        }
        let compact = super::is_compact(&turn.text);
        if compact && new {
            (self.conn, *self.session.lock().unwrap()) = (None, None);
            bail!("Todavía no hay nada para resumir");
        }
        conn.choose(&session, "model", &turn.model).await?;
        // Un nivel que este modelo no tiene no impide contestar.
        if let Some(e) = &turn.effort {
            let _ = conn.choose(&session, "thought_level", e).await;
        }
        conn.choose(&session, "mode", mode_name(turn.mode, turn.tools.is_some())).await?;
        let mut prompt = vec![];
        if compact {
            prompt.push(json!({"type": "text", "text": "/compact"}));
        } else {
            let sealed = turn.guard.as_ref().is_some_and(|g| guard::sealed(&g.project));
            let mut text = crate::attach::request(&turn.text, &turn.attachments, sealed)?;
            if let Some(g) = &turn.guard {
                for extra in guard::before(g, &self.home, &turn.cwd, &turn.text, new).await? {
                    text.push_str(&format!("\n\n{extra}"));
                }
            }
            prompt.extend(turn.past.iter().filter(|_| new).map(|p| json!({"type": "text", "text": p})));
            prompt.push(json!({"type": "text", "text": text}));
            prompt.extend(crate::attach::images(&turn.attachments)?.into_iter().map(|i| json!({"type": "image", "mimeType": i.media_type, "data": i.data})));
        }
        conn.next_id += 1;
        let mut s = conn.shared.lock().unwrap();
        (s.busy, s.last, s.mode, s.cwd, s.guard) = (true, conn.next_id, turn.mode, turn.cwd.clone(), turn.guard.clone());
        s.message = None;
        if compact {
            let id = format!("compact-{}", conn.next_id);
            let _ = self.events.send(compacted(&s.chat, &id, false, true, ""));
            s.compacting = Some(id);
        }
        conn.proc.send(ask(conn.next_id, "session/prompt", json!({"sessionId": session, "prompt": prompt}))).inspect_err(|_| s.busy = false)
    }

    /// Un segundo pedido se suma a la respuesta en curso: el programa da por terminado el primero y sigue con los dos.
    pub fn steer(&mut self, text: &str) -> bool {
        let (Some(conn), Some(session)) = (&mut self.conn, self.session.lock().unwrap().clone()) else { return false };
        let mut s = conn.shared.lock().unwrap();
        if !s.busy || s.compacting.is_some() || !s.pending.is_empty() {
            return false;
        }
        conn.next_id += 1;
        s.last = conn.next_id;
        conn.proc.send(ask(conn.next_id, "session/prompt", json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]}))).is_ok()
    }

    /// `true` si abrió una conversación nueva, `false` si retomó la anterior.
    async fn connect(&mut self, turn: &Turn) -> Result<bool> {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("acp").current_dir(&turn.cwd);
        let mut hooks = None;
        if let Some(g) = &turn.guard {
            cmd.env(guard::SOCKET, &g.socket).env(guard::PROJECT, &g.project);
            let settings = guard::Settings::load(&self.home, &g.project)?;
            if let Some(config) = guard::for_antigravity(&settings, &guard::command()?) {
                let dir = tempfile::Builder::new().prefix("kravn-").tempdir()?;
                std::fs::create_dir(dir.path().join(".agents"))?;
                std::fs::write(dir.path().join(".agents/hooks.json"), config.to_string())?;
                cmd.arg("--add-dir").arg(dir.path());
                hooks = Some(dir);
            }
        }
        let (proc, rx) = JsonProcess::spawn(cmd)?;
        let shared = Arc::new(Mutex::new(Shared { chat: turn.chat.clone(), alive: true, mode: turn.mode, cwd: turn.cwd.clone(), guard: turn.guard.clone(), ..Shared::default() }));
        tokio::spawn(read_loop(rx, proc.sender(), shared.clone(), self.events.clone(), self.home.clone()));
        let mut conn = Conn { proc, shared, next_id: 0, computer: turn.context.computer(), chosen: HashMap::new(), _hooks: hooks };
        let client = json!({"name": "kravn-code", "title": "Kravn Code", "version": env!("CARGO_PKG_VERSION")});
        // Con `elicitation`, sus preguntas llegan con las opciones en vez de como texto.
        let can = json!({"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false, "elicitation": {"form": {}}});
        conn.call("initialize", json!({"protocolVersion": 1, "clientCapabilities": can, "clientInfo": client})).await?;
        let mut params = json!({"cwd": turn.cwd, "mcpServers": crate::mcp::for_acp(&turn.context.mcp)?});
        params["_meta"]["antigravity"]["systemPrompt"]["append"] = json!(format!("{}{STYLE}", turn.context.text));
        let with = |id: &str| { let mut p = params.clone(); p["sessionId"] = json!(id); p };
        let saved = self.session.lock().unwrap().clone();
        let mut resumed = None;
        if let Some(id) = &saved {
            match conn.call("session/resume", with(id)).await {
                Ok(_) => resumed = Some(id.clone()),
                // La sesión guardada ya no existe: se sigue con lo que guardó Kravn.
                Err(e) if turn.past.is_some() && !e.is::<NoAccount>() => {}
                Err(e) => return Err(e),
            }
        } else if let Some(id) = &turn.fork {
            resumed = conn.call("session/fork", with(id)).await.ok().and_then(|r| r["sessionId"].as_str().map(Into::into));
        }
        let new = resumed.is_none();
        let id = match resumed {
            Some(id) => id,
            None => conn.call("session/new", params).await?["sessionId"].as_str().context("Antigravity no abrió la conversación")?.into(),
        };
        *self.session.lock().unwrap() = Some(id);
        self.conn = Some(conn);
        Ok(new)
    }

    pub fn decide(&mut self, id: &str, decision: Decision) -> Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let pending = conn.shared.lock().unwrap().pending.remove(id);
        match pending {
            Some(Pending::Permission { rpc, allow, deny, .. }) => conn.proc.send(picked(&rpc, if decision == Decision::Allow { &allow } else { &deny })),
            Some(Pending::Question { rpc, .. }) => conn.proc.send(json!({"jsonrpc": "2.0", "id": rpc, "result": {"action": "cancel"}})),
            None => Ok(()),
        }
    }

    pub fn answer(&mut self, id: &str, answers: Option<&[Vec<String>]>) -> Result<()> {
        let Some(answers) = answers else { return self.decide(id, Decision::Deny) };
        let Some(conn) = &self.conn else { return Ok(()) };
        let Some(Pending::Question { rpc, fields }) = conn.shared.lock().unwrap().pending.remove(id) else { return Ok(()) };
        conn.proc.send(json!({"jsonrpc": "2.0", "id": rpc, "result": {"action": "accept", "content": filled(&fields, answers)}}))
    }

    pub fn set_mode(&mut self, mode: Mode) -> Changed {
        let session = self.session.lock().unwrap().clone();
        let (Some(conn), Some(session)) = (&mut self.conn, session) else { return Changed { applied: true, settled: vec![] } };
        let settled: Vec<String> = {
            let mut s = conn.shared.lock().unwrap();
            s.mode = mode;
            let free = |p: &Pending| matches!(p, Pending::Permission { edit, restricted, .. } if mode == Mode::Bypass && !restricted || *edit && matches!(mode, Mode::AcceptEdits | Mode::Auto));
            s.pending.iter().filter(|(_, p)| free(p)).map(|(id, _)| id.clone()).collect()
        };
        conn.next_id += 1;
        conn.chosen.insert("mode", mode_name(mode, false).into());
        let applied = conn.proc.send(ask(conn.next_id, "session/set_config_option", json!({"sessionId": session, "configId": "mode", "value": mode_name(mode, false)}))).is_ok();
        for id in &settled {
            let _ = self.decide(id, Decision::Allow);
        }
        Changed { applied, settled }
    }

    pub fn deny_all(&mut self) {
        let ids: Vec<String> = self.conn.iter().flat_map(|c| c.shared.lock().unwrap().pending.keys().cloned().collect::<Vec<_>>()).collect();
        for id in ids {
            let _ = self.decide(&id, Decision::Deny);
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        let (Some(conn), Some(session)) = (&self.conn, self.session.lock().unwrap().clone()) else { return Ok(()) };
        conn.proc.send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))
    }
}

impl Conn {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.shared.lock().unwrap();
            if !s.alive {
                bail!("El programa se cerró");
            }
            s.waiters.insert(self.next_id, tx);
        }
        self.proc.send(ask(self.next_id, method, params))?;
        let r = tokio::time::timeout(Duration::from_secs(60), rx)
            .await
            .map_err(|_| anyhow!("El programa no respondió a tiempo"))?
            .map_err(|_| anyhow!("El programa se cerró"))?;
        match r.get("error") {
            Some(e) if signed_out(e) => Err(NoAccount.into()),
            Some(e) => bail!("{}", e["message"].as_str().unwrap_or("error desconocido")),
            None => Ok(r["result"].clone()),
        }
    }

    async fn choose(&mut self, session: &str, what: &'static str, value: &str) -> Result<()> {
        if self.chosen.get(what).is_some_and(|v| v == value) {
            return Ok(());
        }
        self.call("session/set_config_option", json!({"sessionId": session, "configId": what, "value": value})).await?;
        // Cambiar el modelo vuelve a su nivel de fábrica.
        if what == "model" {
            self.chosen.remove("thought_level");
        }
        self.chosen.insert(what, value.into());
        Ok(())
    }
}

fn ask(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn picked(rpc: &Value, option: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": rpc, "result": {"outcome": {"outcome": "selected", "optionId": option}}})
}

fn signed_out(error: &Value) -> bool {
    error["code"] == -32000 && error["message"].as_str().is_some_and(|m| m.to_lowercase().contains("authentic"))
}

/// Su modo «plan» entrega un documento y espera que se lo aprueben: a un agente de solo lectura se le frena la escritura acá.
fn mode_name(mode: Mode, agent: bool) -> &'static str {
    match mode {
        Mode::Plan if !agent => "plan",
        Mode::AcceptEdits => "accept-edits",
        Mode::Auto => "auto",
        // Sin permisos, contesta Kravn: así siguen valiendo las reglas del proyecto.
        Mode::Ask | Mode::Bypass | Mode::Plan => "default",
    }
}

fn compacted(chat: &str, id: &str, done: bool, ok: bool, detail: &str) -> Event {
    let detail = if ok { super::COMPACTED_DETAIL } else { detail };
    Event::Tool { chat: chat.into(), id: id.into(), title: super::COMPACTED.into(), detail: detail.into(), done, ok, about: String::new(), output: String::new() }
}

/// Una acción con los nombres de Claude Code, que son los que usan las reglas del usuario y el panel.
pub(crate) fn known(name: &str, args: &Value) -> (String, Value) {
    let first = |keys: &[&str]| keys.iter().find_map(|k| args[*k].as_str()).unwrap_or_default();
    let path = first(&["Path", "AbsolutePath", "TargetFile"]);
    match name {
        "run_command" => ("Bash".into(), json!({"command": first(&["CommandLine"])})),
        "read_file" | "view_file" => ("Read".into(), json!({"file_path": path})),
        "write_file" | "write_to_file" => ("Write".into(), json!({"file_path": path, "content": first(&["Content", "CodeContent"])})),
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            ("Edit".into(), json!({"file_path": path, "old_string": first(&["Target", "TargetContent"]), "new_string": first(&["Replacement", "ReplacementContent"])}))
        }
        "call_mcp_tool" => (format!("mcp__{}__{}", first(&["ServerName"]), first(&["ToolName"])), args["Arguments"].clone()),
        _ => (name.into(), args.clone()),
    }
}

/// Los argumentos que cambió un hook del proyecto, con los nombres de Antigravity.
pub(crate) fn rewritten(name: &str, input: &Value) -> Option<Value> {
    match name {
        "run_command" => Some(json!({"CommandLine": input["command"].as_str()?})),
        "call_mcp_tool" => Some(json!({"Arguments": input})),
        _ => None,
    }
}

/// También una acción que Kravn no conoce, si dice que edita un archivo.
fn action(u: &Value) -> (String, Value) {
    let args = if u["rawInput"].is_object() { &u["rawInput"] } else { &u["args"] };
    let (tool, input) = known(u["name"].as_str().unwrap_or_default(), args);
    match u["locations"][0]["path"].as_str() {
        Some(path) if u["kind"] == "edit" && input["file_path"].as_str().is_none_or(str::is_empty) => ("Edit".into(), json!({"file_path": path})),
        _ => (tool, input),
    }
}

async fn read_loop(mut rx: mpsc::UnboundedReceiver<Value>, tx: mpsc::UnboundedSender<Value>, shared: Arc<Mutex<Shared>>, events: Events, home: PathBuf) {
    while let Some(v) = rx.recv().await {
        let mut s = shared.lock().unwrap();
        match (v["method"].as_str(), v.get("id")) {
            (None, Some(id)) => {
                let id = id.as_u64().unwrap_or_default();
                if let Some(w) = s.waiters.remove(&id) {
                    let _ = w.send(v);
                } else if s.busy && id == s.last {
                    finish(&mut s, &v, &events);
                }
            }
            (Some("session/request_permission"), Some(id)) => {
                let (rpc, p) = (id.clone(), v["params"].clone());
                tokio::spawn(permission(rpc, p, tx.clone(), shared.clone(), events.clone(), home.clone()));
            }
            (Some("elicitation/create"), Some(id)) => {
                let fields = v["params"]["requestedSchema"]["properties"].as_object().cloned().unwrap_or_default();
                let questions = questions(&fields, v["params"]["message"].as_str().unwrap_or_default());
                if questions.is_empty() {
                    let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": {"action": "decline"}}));
                    continue;
                }
                let _ = events.send(Event::Question { chat: s.chat.clone(), id: id.to_string(), questions });
                s.pending.insert(id.to_string(), Pending::Question { rpc: id.clone(), fields });
            }
            // Lo que Kravn no sabe mostrar, no se aprueba.
            (Some(_), Some(id)) => {
                let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Kravn Code no admite este pedido"}}));
            }
            (Some("session/update"), None) => update(&mut s, &v["params"]["update"], &events),
            _ => {}
        }
    }
    let mut s = shared.lock().unwrap();
    s.alive = false;
    s.waiters.clear();
    s.pending.clear();
    if std::mem::take(&mut s.busy) {
        let _ = events.send(Event::Error { chat: Some(s.chat.clone()), message: "El programa se cerró. Podés volver a escribir para retomar.".into() });
        let _ = events.send(Event::Done { chat: s.chat.clone() });
    }
}

/// Un permiso: primero deciden las reglas y los hooks del proyecto, después el modo elegido y, si no alcanza, el usuario.
async fn permission(rpc: Value, p: Value, tx: mpsc::UnboundedSender<Value>, shared: Arc<Mutex<Shared>>, events: Events, home: PathBuf) {
    let u = &p["toolCall"];
    let (tool, input) = action(u);
    let option = |kind: &str| p["options"].as_array().into_iter().flatten().find(|o| o["kind"] == kind).map(|o| o["optionId"].clone());
    let (Some(allow), Some(deny)) = (option("allow_once"), option("reject_once")) else {
        let _ = tx.send(json!({"jsonrpc": "2.0", "id": rpc, "result": {"outcome": {"outcome": "cancelled"}}}));
        return;
    };
    let (guard, cwd) = { let s = shared.lock().unwrap(); (s.guard.clone(), s.cwd.clone()) };
    let (verdict, restricted) = match &guard {
        Some(g) => (guard::permit(g, &home, &cwd, &tool, &input).await, guard::restricted(&g.project, &cwd, &tool, &input)),
        None => (None, false),
    };
    let edit = matches!(tool.as_str(), "Write" | "Edit");
    // Lo atiende Kravn, que ya pide permiso por cada cosa que hace falta.
    let ours = [crate::host::SERVER, crate::mcp::COMPUTER].iter().any(|s| tool.starts_with(&format!("mcp__{s}__")));
    let mut s = shared.lock().unwrap();
    let decided = match s.mode {
        _ if !s.busy => Some(false),
        Mode::Plan if edit => Some(false),
        _ if verdict.is_some() => verdict,
        _ if restricted => None,
        Mode::Bypass => Some(true),
        _ => ours.then_some(true),
    };
    if let Some(yes) = decided {
        let _ = tx.send(picked(&rpc, if yes { &allow } else { &deny }));
        return;
    }
    let (name, detail) = describe(&tool, &input);
    let mut title = match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
        Some((server, tool)) => format!("Usar {server} · {tool}"),
        None if tool == "Bash" => "Ejecutar comando".into(),
        None => name,
    };
    if let Some(h) = parent(u).and_then(|t| s.helpers.iter().find(|h| h.thread.as_deref() == Some(t))) {
        title = format!("{}: {title}", h.show.name());
    }
    let id = rpc.to_string();
    let inside = input["file_path"].as_str().is_some_and(|f| super::codex::inside(&cwd, Path::new(f)));
    s.pending.insert(id.clone(), Pending::Permission { rpc, allow, deny, edit: edit && inside && !restricted, restricted });
    let files = u["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "diff").filter_map(|c| {
        Some(Proposed { path: cwd.join(c["path"].as_str()?).display().to_string(), before: c["oldText"].as_str().unwrap_or_default().into(), after: c["newText"].as_str()?.into() })
    });
    let _ = events.send(Event::Permission { chat: s.chat.clone(), id, title, detail, files: files.collect() });
}

/// Lo de un agente trae adelante la conversación en la que trabaja.
fn parent(u: &Value) -> Option<&str> {
    u["toolCallId"].as_str()?.split_once(':').map(|(thread, _)| thread)
}

fn update(s: &mut Shared, u: &Value, events: &Events) {
    let chat = s.chat.clone();
    if u["sessionUpdate"] == "usage_update" {
        if let (Some(used @ 1..), Some(window)) = (u["used"].as_u64(), u["size"].as_u64()) {
            let _ = events.send(Event::Usage { chat, used, window });
        }
        return;
    }
    // Fuera de un pedido solo puede ser lo que ya se había dicho.
    if !s.busy {
        return;
    }
    let text = || u["content"]["text"].as_str().unwrap_or_default().to_string();
    let event = match u["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => {
            let now = u["messageId"].as_str().map(String::from);
            let other = s.message.is_some() && now != s.message;
            s.message = now.or(Some(String::new()));
            Event::Text { chat, delta: format!("{}{}", if other { "\n\n" } else { "" }, text()) }
        }
        Some("agent_thought_chunk") => Event::Thinking { chat, delta: text() },
        Some("plan") => {
            let status = |s: &Value| match s.as_str() {
                Some("completed") => TaskStatus::Completed,
                Some("in_progress") => TaskStatus::InProgress,
                _ => TaskStatus::Pending,
            };
            let tasks = u["entries"].as_array().into_iter().flatten().map(|t| Task { text: t["content"].as_str().unwrap_or_default().into(), status: status(&t["status"]) });
            Event::Tasks { chat, tasks: tasks.collect() }
        }
        Some("tool_call" | "tool_call_update") => return tool(s, u, events),
        _ => return,
    };
    let _ = events.send(event);
}

fn tool(s: &mut Shared, u: &Value, events: &Events) {
    let (chat, id) = (s.chat.clone(), u["toolCallId"].as_str().unwrap_or_default().to_string());
    let args = &u["rawInput"];
    let text = |k: &str| args[k].as_str().unwrap_or_default();
    let done = matches!(u["status"].as_str(), Some("completed" | "failed"));
    let fresh = if done { !s.open.remove(&id) } else { s.open.insert(id.clone()) };
    // Avisa varias veces lo mismo: alcanza con cuando empieza y cuando termina.
    if !done && !fresh {
        return;
    }
    match u["name"].as_str() {
        // Se ve como pregunta.
        Some("ask_question") => return,
        Some("invoke_subagent") => {
            if !s.helpers.iter().any(|h| h.call == id) {
                let name = if text("Role").is_empty() { "Antigravity" } else { text("Role") };
                s.helpers.push(Assistant { call: id.clone(), thread: None, show: Helper::new(&id, name, "Antigravity", text("Prompt").into()) });
            }
            let failed = u["status"] == "failed";
            if let Some(h) = s.helpers.iter_mut().find(|h| h.call == id).filter(|_| fresh || failed) {
                h.show.running = !failed;
                let _ = events.send(h.show.show(&chat, !failed));
            }
            return;
        }
        // El plan que propone va en la conversación: es lo que el usuario tiene que leer.
        Some("write_file" | "write_to_file") if s.mode == Mode::Plan && args["ArtifactMetadata"].is_object() => {
            if done {
                s.message = None;
                let _ = events.send(Event::Text { chat, delta: format!("\n\n{}\n\n", args["Content"].as_str().unwrap_or(text("CodeContent"))) });
            }
            return;
        }
        _ => {}
    }
    let (tool, input) = action(u);
    let (title, detail) = describe(&tool, &input);
    // Lo de un agente va en su línea. Sus cambios, además, se ven y se cuentan como los demás.
    if let Some(thread) = parent(u) {
        let at = s.helpers.iter().position(|h| h.thread.as_deref() == Some(thread)).or_else(|| s.helpers.iter().position(|h| h.thread.is_none() && h.show.running));
        if let Some(h) = at.and_then(|i| s.helpers.get_mut(i)) {
            h.thread = Some(thread.into());
            if fresh {
                h.show.step(&title, &detail);
                let _ = events.send(h.show.show(&chat, true));
            }
            if !matches!(tool.as_str(), "Write" | "Edit") {
                return;
            }
        }
    }
    let ok = u["status"] != "failed" && u["rawOutput"]["exit_code"].as_i64().is_none_or(|c| c == 0);
    let said = || u["content"].as_array().into_iter().flatten().filter_map(|c| c["content"]["text"].as_str()).collect::<Vec<_>>().join("\n");
    // Lo que leyó de un archivo ya está en el archivo.
    let output = if done && (title == COMMAND || !ok) { super::clip(printed(&said())) } else { String::new() };
    let _ = events.send(Event::Tool { chat, id, title, detail, done, ok, about: text("toolSummary").into(), output });
}

/// "Command exited with code 0.\n\nCommand output:\nuno" → "uno".
fn printed(text: &str) -> &str {
    text.split_once("Command output:\n").filter(|(before, _)| before.starts_with("Command exited")).map_or(text, |(_, out)| out)
}

fn finish(s: &mut Shared, v: &Value, events: &Events) {
    let chat = s.chat.clone();
    let mut error = v["error"].is_object().then(|| v["error"]["message"].as_str().unwrap_or("error desconocido").to_string());
    if v["result"]["stopReason"] == "refusal" {
        error = Some("El modelo no quiso responder este pedido".into());
    }
    for mut h in s.helpers.drain(..).filter(|h| h.show.running) {
        h.show.running = false;
        let _ = events.send(h.show.show(&chat, error.is_none() && v["result"]["stopReason"] != "cancelled"));
    }
    if let Some(id) = s.compacting.take() {
        let ok = error.is_none() && v["result"]["stopReason"] != "cancelled";
        let _ = events.send(compacted(&chat, &id, true, ok, error.take().as_deref().unwrap_or_default()));
    }
    if signed_out(&v["error"]) {
        s.alive = false;
        let _ = events.send(Event::SignedOut { chat: chat.clone(), provider: ProviderId::Antigravity });
    } else if let Some(message) = error {
        let _ = events.send(Event::Error { chat: Some(chat.clone()), message });
    }
    s.busy = false;
    s.pending.clear();
    s.open.clear();
    let _ = events.send(Event::Done { chat });
}

/// Las opciones de un campo: qué se manda y qué se lee.
fn options(field: &Value) -> Vec<(Value, String)> {
    let from = if field["type"] == "array" { &field["items"] } else { field };
    let titled = ["oneOf", "anyOf"].iter().filter_map(|k| from[*k].as_array()).flatten().map(|o| (o["const"].clone(), o["title"].as_str().or(o["const"].as_str()).unwrap_or_default().into()));
    let plain = from["enum"].as_array().into_iter().flatten().map(|v| (v.clone(), v.as_str().unwrap_or_default().into()));
    let yes = (from["type"] == "boolean").then(|| [(json!(true), "Sí".into()), (json!(false), "No".into())]);
    titled.chain(plain).chain(yes.into_iter().flatten()).collect()
}

const OTHER: &str = "_other";

/// `q1_other` es la respuesta escrita de `q1`: el panel ya da ese lugar en cada pregunta.
fn asked(fields: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    fields.iter().filter(|(k, _)| !k.strip_suffix(OTHER).is_some_and(|k| fields.contains_key(k)))
}

fn questions(fields: &Map<String, Value>, message: &str) -> Vec<Question> {
    asked(fields).map(|(key, f)| Question {
        header: String::new(),
        text: f["title"].as_str().or(f["description"].as_str()).map_or_else(|| format!("{message} {key}").trim().into(), Into::into),
        options: options(f).into_iter().map(|(_, label)| Choice { label, description: String::new() }).collect(),
        multiple: f["type"] == "array",
    }).collect()
}

fn filled(fields: &Map<String, Value>, answers: &[Vec<String>]) -> Value {
    let mut out = Map::new();
    for ((key, f), given) in asked(fields).zip(answers) {
        let options = options(f);
        let (picked, written): (Vec<_>, Vec<_>) = given.iter().map(|a| options.iter().find(|(_, label)| label == a).map(|o| o.0.clone()).ok_or(a)).partition(Result::is_ok);
        let mut picked: Vec<Value> = picked.into_iter().flatten().collect();
        let written = written.into_iter().filter_map(Result::err).cloned().collect::<Vec<_>>().join(", ");
        let other = format!("{key}{OTHER}");
        if !written.is_empty() && fields.contains_key(&other) {
            out.insert(other, json!(written));
        } else if !written.is_empty() {
            picked.push(match f["type"].as_str() {
                Some("number" | "integer") => written.trim().parse::<f64>().map_or(json!(written), |n| if n.fract() == 0.0 { json!(n as i64) } else { json!(n) }),
                _ => json!(written),
            });
        }
        if f["type"] == "array" {
            out.insert(key.clone(), json!(picked));
        } else if let Some(v) = picked.into_iter().next() {
            out.insert(key.clone(), v);
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Talk { shared: Arc<Mutex<Shared>>, to: mpsc::UnboundedSender<Value>, back: mpsc::UnboundedReceiver<Value>, events: mpsc::UnboundedReceiver<Event> }

    fn talk(mode: Mode) -> Talk {
        let shared = Arc::new(Mutex::new(Shared { chat: "c".into(), alive: true, busy: true, last: 9, mode, cwd: std::env::temp_dir(), ..Shared::default() }));
        let ((to, rx), (tx, back), (out, events)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel(), mpsc::unbounded_channel());
        tokio::spawn(read_loop(rx, tx, shared.clone(), out, "/h".into()));
        Talk { shared, to, back, events }
    }

    impl Talk {
        fn update(&self, u: Value) {
            self.to.send(json!({"method": "session/update", "params": {"update": u}})).unwrap();
        }

        fn ask(&self, id: &str, name: &str, args: Value) {
            let options = json!([{"optionId": "a", "kind": "allow_once"}, {"optionId": "d", "kind": "reject_once"}]);
            self.to.send(json!({"id": id, "method": "session/request_permission", "params": {"toolCall": {"toolCallId": "x", "name": name, "rawInput": args}, "options": options}})).unwrap();
        }

        async fn next(&mut self) -> Event {
            tokio::time::timeout(Duration::from_secs(5), self.events.recv()).await.unwrap().unwrap()
        }

        async fn reply(&mut self) -> Value {
            tokio::time::timeout(Duration::from_secs(5), self.back.recv()).await.unwrap().unwrap()
        }
    }

    fn command(id: &str, status: &str) -> Value {
        json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "name": "run_command", "status": status, "kind": "execute", "rawInput": {"CommandLine": "ls", "toolSummary": "Ver"},
            "rawOutput": {"exit_code": 2}, "content": [{"content": {"type": "text", "text": "Command exited with code 2.\n\nCommand output:\nuno"}}]})
    }

    #[tokio::test]
    async fn an_action_is_shown_when_it_starts_and_when_it_ends() {
        let mut t = talk(Mode::Ask);
        for status in ["in_progress", "pending", "in_progress", "completed"] {
            t.update(command("k", status));
        }
        t.to.send(json!({"id": 9, "result": {"stopReason": "end_turn"}})).unwrap();
        let Event::Tool { done: false, about, .. } = t.next().await else { panic!() };
        assert_eq!(about, "Ver");
        let Event::Tool { done: true, ok, output, title, .. } = t.next().await else { panic!() };
        assert_eq!((ok, output.as_str(), title.as_str()), (false, "uno", COMMAND));
        assert!(matches!(t.next().await, Event::Done { .. }));
    }

    #[tokio::test]
    async fn the_answer_ends_with_the_last_message_the_user_wrote() {
        let mut t = talk(Mode::Ask);
        t.shared.lock().unwrap().last = 10;
        t.to.send(json!({"id": 9, "result": {"stopReason": "end_turn"}})).unwrap();
        for (id, text) in [("1", "a"), ("1", "b"), ("2", "c")] {
            t.update(json!({"sessionUpdate": "agent_message_chunk", "messageId": id, "content": {"text": text}}));
        }
        t.to.send(json!({"id": 10, "result": {"stopReason": "end_turn"}})).unwrap();
        for expected in ["a", "b", "\n\nc"] {
            assert_eq!(t.next().await, Event::Text { chat: "c".into(), delta: expected.into() });
        }
        assert!(matches!(t.next().await, Event::Done { .. }));
    }

    #[tokio::test]
    async fn the_steps_of_an_agent_go_in_its_line() {
        let mut t = talk(Mode::Ask);
        t.update(json!({"sessionUpdate": "tool_call", "toolCallId": "s1", "name": "invoke_subagent", "status": "in_progress", "rawInput": {"Role": "Lector", "Prompt": "contá"}}));
        t.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "s1", "name": "invoke_subagent", "status": "completed", "rawInput": {}}));
        t.update(command("otra:k", "pending"));
        t.update(command("otra:k", "completed"));
        t.to.send(json!({"id": 9, "result": {"stopReason": "end_turn"}})).unwrap();
        let mut seen = vec![];
        loop {
            match t.next().await {
                Event::Tool { title, detail, done, .. } => seen.push((title, detail, done)),
                Event::Done { .. } => break,
                e => panic!("{e:?}"),
            }
        }
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(seen.iter().all(|s| s.0 == "Agente Lector · Antigravity") && seen[1].1.contains("· $ ls") && seen[2].2, "{seen:?}");
    }

    #[tokio::test]
    async fn each_mode_asks_what_it_should() {
        let edit = json!({"Path": "a.txt", "Target": "x", "Replacement": "y"});
        for (mode, name, args, expected) in [
            (Mode::Bypass, "run_command", json!({"CommandLine": "rm x"}), "a"),
            (Mode::Plan, "edit_file", edit.clone(), "d"),
            (Mode::Ask, "call_mcp_tool", json!({"ServerName": crate::host::SERVER, "ToolName": "ListAgents"}), "a"),
        ] {
            let mut t = talk(mode);
            t.ask("1", name, args);
            assert_eq!(t.reply().await["result"]["outcome"]["optionId"], expected, "{mode:?} {name}");
        }
        let mut t = talk(Mode::Ask);
        t.ask("1", "edit_file", edit);
        let Event::Permission { title, detail, .. } = t.next().await else { panic!() };
        assert_eq!((title.as_str(), detail.as_str()), ("Editar a.txt", "-x\n+y"));
        t.ask("2", "call_mcp_tool", json!({"ServerName": "tiempo", "ToolName": "clima", "Arguments": {}}));
        assert!(matches!(t.next().await, Event::Permission { title, .. } if title == "Usar tiempo · clima"));
    }

    #[test]
    fn questions_keep_their_options_and_the_written_answer() {
        let fields = json!({"q1": {"type": "string", "title": "¿Color?", "oneOf": [{"const": "1", "title": "Rojo"}, {"const": "2", "title": "Azul"}]}, "q1_other": {"type": "string"},
            "q2": {"type": "array", "title": "¿Cuáles?", "items": {"anyOf": [{"const": "1", "title": "A"}, {"const": "2", "title": "B"}]}}, "n": {"type": "integer", "title": "¿Cuántos?"}});
        let fields = fields.as_object().unwrap();
        let q = questions(fields, "");
        assert_eq!(q.iter().map(|q| (q.text.as_str(), q.options.len(), q.multiple)).collect::<Vec<_>>(), [("¿Color?", 2, false), ("¿Cuáles?", 2, true), ("¿Cuántos?", 0, false)]);
        let s = |all: &[&str]| all.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(filled(fields, &[s(&["Azul"]), s(&["A", "B"]), s(&["3"])]), json!({"q1": "2", "q2": ["1", "2"], "n": 3}));
        assert_eq!(filled(fields, &[s(&["verde"]), s(&[]), s(&[])]), json!({"q1_other": "verde", "q2": []}));
    }

    #[tokio::test]
    async fn the_plan_is_read_in_the_conversation() {
        let mut t = talk(Mode::Plan);
        t.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "p", "name": "write_file", "status": "completed", "kind": "edit", "rawInput": {"Path": "/x/implementation_plan.md", "Content": "## Plan", "ArtifactMetadata": {}}}));
        assert!(matches!(t.next().await, Event::Text { delta, .. } if delta.contains("## Plan")));
    }
}
