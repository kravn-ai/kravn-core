//! Conector para `codex app-server`. Atiende Codex y, con el motor incluido, Ollama.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use kravn_protocol::{Decision, Event, Limit, Mode, Proposed, ProviderId, Task, TaskStatus};
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::{Changed, Events, Helper, Session, Turn};
use crate::guard;
use crate::process::JsonProcess;

#[derive(Debug, Clone)]
pub struct Launch {
    pub bin: PathBuf,
    pub args: Vec<String>,
    /// Configuración aislada para el motor incluido; `None` usa la del usuario.
    pub codex_home: Option<PathBuf>,
    /// `Some("ollama")` para modelos locales.
    pub model_provider: Option<String>,
}

pub struct Codex {
    launch: Launch,
    events: Events,
    conn: Option<Conn>,
    /// Sobrevive a un reinicio para retomar la conversación.
    thread: Session,
    /// El modelo local ya recibió el contexto en un pedido.
    briefed: bool,
}

struct Conn {
    proc: JsonProcess,
    shared: Arc<Mutex<Shared>>,
    next_id: u64,
    /// Los servidores MCP se eligen al abrir: para agregar este hay que volver a empezar.
    computer: bool,
}

struct Shared {
    chat: String,
    alive: bool,
    busy: bool,
    turn: Option<String>,
    waiters: HashMap<u64, oneshot::Sender<Value>>,
    pending: HashMap<String, Pending>,
    /// Permisos con los que empezó la respuesta, y los que eligió el usuario después.
    policy: Mode,
    mode: Mode,
    cwd: PathBuf,
    /// Cambios anunciados que salen de la carpeta del proyecto o tocan su configuración.
    outside: HashSet<String>,
    /// Cambios de archivo anunciados, para mostrarlos al pedir permiso.
    changes: HashMap<String, Vec<(String, String, String)>>,
    /// Última acción y cuántas veces seguidas se pidió.
    repeated: (String, u32),
    provider: ProviderId,
    /// La conversación con el usuario. Lo que llega de otra es de un agente que abrió el modelo.
    main: Option<String>,
    helpers: HashMap<String, Helper>,
}

/// Huellas de los hooks de Kravn que ya informó Codex.
static HASHES: Mutex<Vec<(String, String)>> = Mutex::new(vec![]);

/// El Codex del usuario no tiene elegido cómo aislar los comandos en Windows.
static CONTAIN: AtomicBool = AtomicBool::new(false);
/// Ya se avisó que Linux no deja aislarlos.
static WARNED: AtomicBool = AtomicBool::new(false);

const TEAM: &str = "Podés abrir agentes por tu cuenta, sin que el usuario lo pida, como dice «Repartir el trabajo» en tus instrucciones: solo para partes que llevan varios minutos cada una. Antes de terminar tu respuesta, esperá a todos los que abriste.";
const LIMITS: &str = "kravn-limits";

/// Veces seguidas que se admite la misma acción. Un modelo chico puede repetirla sin fin.
const MAX_REPEATS: u32 = 6;

struct Pending {
    rpc_id: Value,
    method: String,
    /// Identificador de cada pregunta, en orden.
    questions: Vec<String>,
    /// Edita archivos del proyecto y nada más.
    edit: bool,
}

impl Shared {
    /// `false` si es de un agente que abrió el modelo.
    fn own(&self, p: &Value) -> bool {
        self.main.as_deref().zip(p["threadId"].as_str()).is_none_or(|(main, t)| main == t)
    }

    /// Anota un cambio de archivos, para mostrarlo si hay que pedir permiso.
    fn announce(&mut self, item: &Value) {
        if item["type"] != "fileChange" {
            return;
        }
        let id = item["id"].as_str().unwrap_or_default().to_string();
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let all = item["changes"].as_array().into_iter().flatten();
        let mut paths = all.clone().flat_map(|c| [&c["path"], &c["kind"]["move_path"]]).filter_map(Value::as_str);
        if paths.any(|p| !inside(&self.cwd, p.as_ref())) {
            self.outside.insert(id.clone());
        }
        self.changes.insert(id, all.map(|c| (text(&c["path"]), c["kind"]["type"].as_str().or(c["kind"].as_str()).unwrap_or_default().into(), text(&c["diff"]))).collect());
    }

    /// Codex no cambia los permisos de una respuesta que ya empezó: si el usuario los aflojó, aprueba Kravn.
    fn allows(&self, method: &str, edit: bool) -> bool {
        self.mode != self.policy && method != "question" && match self.mode {
            Mode::Bypass => true,
            Mode::AcceptEdits | Mode::Auto => edit,
            Mode::Ask | Mode::Plan => false,
        }
    }
}

/// `true` si el archivo está en la carpeta, sin seguir enlaces hacia afuera, y no es configuración.
pub(crate) fn inside(cwd: &Path, path: &Path) -> bool {
    use std::path::Component;
    let path = cwd.join(path);
    let private = |c: Component| matches!(c, Component::ParentDir) || [".git", ".codex", ".agents", ".claude", ".kravn"].iter().any(|n| c.as_os_str().eq_ignore_ascii_case(n));
    // Windows abre `.git` también con otros nombres: `GIT~1`, `.git.`, `.git::$DATA`.
    let private = |c: Component| private(c) || cfg!(windows) && { let n = c.as_os_str().to_string_lossy(); n.contains(['~', ':']) || n.ends_with(['.', ' ']) };
    let Ok(rest) = path.strip_prefix(cwd) else { return false };
    let real = path.ancestors().find(|p| p.symlink_metadata().is_ok()).and_then(|p| p.canonicalize().ok());
    !rest.components().any(private) && real.zip(cwd.canonicalize().ok()).is_some_and(|(p, c)| p.starts_with(c))
}

impl Codex {
    pub fn new(launch: Launch, events: Events, thread: Session) -> Self {
        Codex { launch, events, conn: None, thread, briefed: false }
    }

    pub async fn send(&mut self, turn: Turn) -> Result<()> {
        let mut past = None;
        let mut new = self.thread.lock().unwrap().is_none();
        let alive = self.conn.as_ref().is_some_and(|c| { let s = c.shared.lock().unwrap(); s.alive && (s.busy || c.computer == turn.context.computer()) });
        if !alive {
            self.conn = None;
            new = self.connect(&turn).await?;
            if new {
                past = turn.past.as_ref();
            }
        }
        // Ollama descarta los mensajes de rol `developer`: un modelo local recibe el contexto en el primer pedido.
        let first = self.launch.model_provider.is_some() && !self.briefed && !turn.context.text.is_empty();
        let thread = self.thread.lock().unwrap().clone().context("sin conversación")?;
        let conn = self.conn.as_mut().context("sin conexión")?;
        {
            let mut s = conn.shared.lock().unwrap();
            if s.busy {
                bail!("Todavía hay una respuesta en curso");
            }
            s.busy = true;
            (s.policy, s.mode, s.cwd) = (turn.mode, turn.mode, turn.cwd.clone());
        }
        if super::is_compact(&turn.text) {
            let done = if new { Err(anyhow::anyhow!("Todavía no hay nada para resumir")) } else { conn.call("thread/compact/start", json!({"threadId": thread})).await };
            if let Err(e) = done {
                conn.shared.lock().unwrap().busy = false;
                if new {
                    (self.conn, *self.thread.lock().unwrap()) = (None, None);
                }
                return Err(e);
            }
            return Ok(());
        }
        let mut input = vec![json!({"type": "text", "text": crate::attach::request(&turn.text, &turn.attachments, turn.guard.as_ref().is_some_and(|g| guard::sealed(&g.project)))?})];
        if let Some(past) = past {
            input.insert(0, json!({"type": "text", "text": past}));
        }
        if first {
            let text = format!("<contexto>\n{}\n</contexto>\n\nPedido del usuario:", turn.context.text.trim());
            input.insert(0, json!({"type": "text", "text": text}));
        }
        if let Some(c) = &turn.command {
            if let Some(path) = &c.path {
                input.push(json!({"type": "skill", "name": c.name, "path": path}));
            }
        }
        match crate::attach::image_paths(&turn.attachments) {
            Ok(paths) => input.extend(paths.iter().map(|p| json!({"type": "localImage", "path": p}))),
            Err(e) => {
                conn.shared.lock().unwrap().busy = false;
                return Err(e);
            }
        }
        let (approval, sandbox) = policy(turn.mode);
        let sent = conn
            .call(
                "turn/start",
                json!({
                    "threadId": thread, "model": turn.model, "cwd": turn.cwd,
                    "approvalPolicy": approval, "sandboxPolicy": {"type": sandbox},
                    // Sin decirlo, algunas cuentas aprueban solas en vez de preguntar.
                    "approvalsReviewer": if turn.mode == Mode::Auto && self.launch.model_provider.is_none() { "auto_review" } else { "user" },
                    "effort": turn.effort, "input": input,
                }),
            )
            .await;
        match sent {
            Ok(r) => {
                self.briefed = true;
                let mut s = conn.shared.lock().unwrap();
                if s.busy {
                    s.turn = r["turn"]["id"].as_str().map(Into::into);
                }
                Ok(())
            }
            Err(e) => {
                conn.shared.lock().unwrap().busy = false;
                Err(e)
            }
        }
    }

    pub async fn steer(&mut self, text: &str) -> bool {
        let (Some(conn), Some(thread)) = (&mut self.conn, self.thread.lock().unwrap().clone()) else { return false };
        let Some(turn) = conn.shared.lock().unwrap().turn.clone() else { return false };
        // Si la respuesta terminó justo ahora, el programa lo rechaza.
        conn.call("turn/steer", json!({"threadId": thread, "expectedTurnId": turn, "input": [{"type": "text", "text": text}]})).await.is_ok()
    }

    /// `true` si abrió una conversación nueva, `false` si retomó la anterior.
    /// Abre el programa con los permisos y hooks del proyecto puestos.
    async fn open(&mut self, turn: &Turn) -> Result<Conn> {
        let home = crate::os::home();
        let settings = turn.guard.as_ref().map(|g| guard::Settings::load(&home, &g.project)).transpose()?.unwrap_or_default();
        let command = guard::command()?;
        let known = HASHES.lock().unwrap().clone();
        let args = guard::args(&settings, &command, &[]);
        let mut conn = self.spawn(turn, guard::args(&settings, &command, &known)).await?;
        // Sin nada elegido, Codex no aísla los comandos en Windows y pide permiso para cada uno.
        if cfg!(windows) && !self.contained() && conn.call("windowsSandbox/readiness", Value::Null).await.is_ok_and(|r| r["status"] == "notConfigured") {
            CONTAIN.store(true, Ordering::Relaxed);
            conn = self.spawn(turn, guard::args(&settings, &command, &known)).await?;
        }
        if args.is_empty() {
            return Ok(conn);
        }
        // Codex corre un hook solo si confía en él: se le confirma la huella de los de Kravn y de ningún otro.
        for again in [true, false] {
            let list = conn.call("hooks/list", json!({"cwds": [turn.cwd]})).await.unwrap_or_default();
            let ours = guard::ours(&list, &command);
            if ours.len() == args.len() / 2 && ours.iter().all(|h| h.2) {
                return Ok(conn);
            }
            if again {
                let new: Vec<_> = ours.into_iter().map(|(k, h, _)| (k, h)).collect();
                *HASHES.lock().unwrap() = new.clone();
                conn = self.spawn(turn, guard::args(&settings, &command, &new)).await?;
            }
        }
        let _ = self.events.send(Event::Error { chat: Some(turn.chat.clone()), message: "Esta versión de Codex no acepta los permisos y hooks de `.claude/settings.json`: en esta conversación no se aplican.".into() });
        Ok(conn)
    }

    /// Si a este programa le toca el aislamiento que elige Kravn. En el Codex del usuario, solo si no eligió otro.
    fn contained(&self) -> bool {
        self.launch.model_provider.is_some() || CONTAIN.load(Ordering::Relaxed)
    }

    async fn spawn(&self, turn: &Turn, extra: Vec<String>) -> Result<Conn> {
        let mut cmd = Command::new(&self.launch.bin);
        if cfg!(windows) && self.contained() {
            cmd.args(["-c", "windows.sandbox=\"unelevated\""]);
        }
        cmd.args(python()).args(extra).args(&self.launch.args).current_dir(&turn.cwd);
        if let Some(g) = &turn.guard {
            cmd.env(guard::SOCKET, &g.socket).env(guard::PROJECT, &g.project);
        }
        if let Some(home) = &self.launch.codex_home {
            std::fs::create_dir_all(home)?;
            cmd.env("CODEX_HOME", home);
        }
        let (proc, rx) = JsonProcess::spawn(cmd)?;
        let shared = Arc::new(Mutex::new(Shared {
            chat: turn.chat.clone(),
            alive: true,
            busy: false,
            turn: None,
            waiters: HashMap::new(),
            pending: HashMap::new(),
            policy: turn.mode,
            mode: turn.mode,
            cwd: turn.cwd.clone(),
            outside: HashSet::new(),
            changes: HashMap::new(),
            repeated: Default::default(),
            main: None,
            helpers: HashMap::new(),
            provider: if self.launch.model_provider.is_some() { ProviderId::Ollama } else { ProviderId::Codex },
        }));
        tokio::spawn(read_loop(rx, proc.sender(), shared.clone(), self.events.clone()));
        let mut conn = Conn { proc, shared, next_id: 0, computer: turn.context.computer() };
        let client = json!({"name": "kravn-code", "title": "Kravn Code", "version": env!("CARGO_PKG_VERSION")});
        conn.call("initialize", json!({"clientInfo": client})).await?;
        conn.proc.send(json!({"method": "initialized"}))?;
        Ok(conn)
    }

    async fn connect(&mut self, turn: &Turn) -> Result<bool> {
        let mut conn = self.open(turn).await?;
        let mut params = json!({"cwd": turn.cwd, "model": turn.model});
        if let Some(p) = &self.launch.model_provider {
            params["modelProvider"] = json!(p);
        }
        if self.launch.model_provider.is_none() && !turn.context.text.is_empty() {
            params["developerInstructions"] = json!(turn.context.text);
        }
        if let Some(servers) = crate::mcp::for_codex(&turn.context.mcp) {
            params["config"]["mcp_servers"] = json!(servers);
        }
        // Donde la terminal está prohibida ni se ofrece: un modelo chico insiste con ella en vez de usar lo que sí tiene.
        if turn.guard.as_ref().is_some_and(|g| guard::sealed(&g.project)) {
            params["config"]["features"]["shell_tool"] = json!(false);
        }
        // De fábrica, Codex abre agentes solo si el usuario se lo pide.
        if self.launch.model_provider.is_none() && turn.context.team {
            params["config"]["features"]["multi_agent_v2"]["multi_agent_mode_hint_text"] = json!(TEAM);
        }
        let saved = self.thread.lock().unwrap().clone();
        let mut resumed = None;
        if let Some(id) = &saved {
            let mut again = params.clone();
            again["threadId"] = json!(id);
            match conn.call("thread/resume", again).await {
                Ok(r) => resumed = Some(r),
                // La sesión guardada ya no existe: se sigue con lo que guardó Kravn.
                Err(_) if turn.past.is_some() => {}
                Err(e) => return Err(e),
            }
        }
        if let (None, Some(id)) = (&saved, &turn.fork) {
            let mut copy = params.clone();
            copy["threadId"] = json!(id);
            resumed = conn.call("thread/fork", copy).await.ok();
        }
        let new = resumed.is_none();
        let r = match resumed {
            Some(r) => r,
            None => conn.call("thread/start", params).await?,
        };
        // Un modelo local que retoma ya tiene el contexto en su primer mensaje.
        self.briefed |= !new;
        let id = r["thread"]["id"].as_str().context("el motor no abrió la conversación")?.to_string();
        conn.shared.lock().unwrap().main = Some(id.clone());
        *self.thread.lock().unwrap() = Some(id);
        if self.launch.model_provider.is_none() {
            let _ = conn.proc.send(json!({"id": LIMITS, "method": "account/rateLimits/read"}));
        }
        self.conn = Some(conn);
        Ok(new)
    }

    pub fn decide(&mut self, id: &str, decision: Decision) -> Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let pending = conn.shared.lock().unwrap().pending.remove(id);
        if let Some(p) = pending {
            let result = if p.method == "question" { json!({"answers": {}}) } else { answer(&p.method, decision) };
            conn.proc.send(json!({"id": p.rpc_id, "result": result}))?;
        }
        Ok(())
    }

    pub fn answer(&mut self, id: &str, answers: Option<&[Vec<String>]>) -> Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let Some(p) = conn.shared.lock().unwrap().pending.remove(id) else { return Ok(()) };
        let answers: serde_json::Map<String, Value> = p.questions.into_iter().zip(answers.unwrap_or_default()).map(|(q, a)| (q, json!({"answers": a}))).collect();
        conn.proc.send(json!({"id": p.rpc_id, "result": {"answers": answers}}))
    }

    pub fn set_mode(&mut self, mode: Mode) -> Changed {
        let mut settled = vec![];
        let Some(conn) = &self.conn else { return Changed { applied: true, settled } };
        let applied = {
            let mut s = conn.shared.lock().unwrap();
            s.mode = mode;
            settled.extend(s.pending.iter().filter(|(_, p)| s.allows(&p.method, p.edit)).map(|(id, _)| id.clone()));
            s.policy == mode || matches!((s.policy, mode), (Mode::Ask, Mode::AcceptEdits) | (Mode::Ask | Mode::AcceptEdits | Mode::Auto, Mode::Bypass))
        };
        for id in &settled {
            let _ = self.decide(id, Decision::Allow);
        }
        Changed { applied, settled }
    }

    pub fn deny_all(&mut self) {
        let ids: Vec<String> = match &self.conn {
            Some(c) => c.shared.lock().unwrap().pending.keys().cloned().collect(),
            None => return,
        };
        for id in ids {
            let _ = self.decide(&id, Decision::Deny);
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        let (Some(conn), Some(thread)) = (&mut self.conn, self.thread.lock().unwrap().clone()) else { return Ok(()) };
        let turn = conn.shared.lock().unwrap().turn.clone();
        if let Some(turn) = turn {
            conn.next_id += 1;
            conn.proc.send(json!({"id": conn.next_id, "method": "turn/interrupt", "params": {"threadId": thread, "turnId": turn}}))?;
        }
        Ok(())
    }
}

impl Conn {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.shared.lock().unwrap();
            if !s.alive {
                bail!("El programa se cerró");
            }
            s.waiters.insert(id, tx);
        }
        self.proc.send(json!({"id": id, "method": method, "params": params}))?;
        let r = tokio::time::timeout(Duration::from_secs(60), rx)
            .await
            .map_err(|_| anyhow!("El programa no respondió a tiempo"))?
            .map_err(|_| anyhow!("El programa se cerró"))?;
        match r.get("error") {
            Some(e) => bail!("{}", e["message"].as_str().unwrap_or("error desconocido")),
            None => Ok(r["result"].clone()),
        }
    }
}

fn policy(mode: Mode) -> (&'static str, &'static str) {
    match mode {
        // Con "readOnly", GPT da por hecho que no puede escribir y ni lo intenta. Igual pregunta cada cambio.
        Mode::Ask => ("untrusted", "workspaceWrite"),
        Mode::AcceptEdits | Mode::Auto => ("on-request", "workspaceWrite"),
        Mode::Plan => ("never", "readOnly"),
        Mode::Bypass => ("never", "dangerFullAccess"),
    }
}

fn answer(method: &str, d: Decision) -> Value {
    let allow = d == Decision::Allow;
    if method == "mcpServer/elicitation/request" {
        return json!({"action": if allow { "accept" } else { "decline" }, "content": {}});
    }
    json!({"decision": if allow { "accept" } else { "decline" }})
}

async fn read_loop(mut rx: mpsc::UnboundedReceiver<Value>, tx: mpsc::UnboundedSender<Value>, shared: Arc<Mutex<Shared>>, events: Events) {
    while let Some(v) = rx.recv().await {
        let method = v["method"].as_str();
        let mut s = shared.lock().unwrap();
        match (method, v.get("id")) {
            (None, Some(id)) if id == LIMITS => limits(&v["result"]["rateLimits"], &events),
            (None, Some(id)) => {
                if let Some(w) = id.as_u64().and_then(|id| s.waiters.remove(&id)) {
                    let _ = w.send(v);
                }
            }
            (Some("item/tool/requestUserInput"), Some(id)) => {
                let mut input = v["params"].clone();
                let ids = input["questions"].as_array().into_iter().flatten().map(|q| q["id"].as_str().unwrap_or_default().to_string()).collect();
                s.pending.insert(id.to_string(), Pending { rpc_id: id.clone(), method: "question".into(), questions: ids, edit: false });
                let _ = events.send(Event::Question { chat: s.chat.clone(), id: id.to_string(), questions: super::claude::questions(&input.take()) });
            }
            (Some(m), Some(id)) => match ask(&s, m, &v["params"]) {
                Some((mut title, detail)) => {
                    if let Some(h) = v["params"]["threadId"].as_str().and_then(|t| s.helpers.get(t)) {
                        title = format!("{}: {title}", h.name());
                    }
                    let key = id.to_string();
                    let p = &v["params"];
                    let edit = m == "item/fileChange/requestApproval" && p["grantRoot"].is_null() && p["itemId"].as_str().is_some_and(|i| s.changes.contains_key(i) && !s.outside.contains(i));
                    if s.allows(m, edit) {
                        let _ = tx.send(json!({"id": id, "result": answer(m, Decision::Allow)}));
                        continue;
                    }
                    s.pending.insert(key.clone(), Pending { rpc_id: id.clone(), method: m.into(), questions: vec![], edit });
                    let files = v["params"]["itemId"].as_str().filter(|_| m == "item/fileChange/requestApproval").and_then(|i| s.changes.get(i)).map(|c| c.iter().filter_map(proposed).collect());
                    let _ = events.send(Event::Permission { chat: s.chat.clone(), id: key, title, detail, files: files.unwrap_or_default() });
                }
                // Lo que Kravn no sabe mostrar, no se aprueba.
                None => {
                    let _ = tx.send(json!({"id": id, "error": {"code": -32601, "message": "Kravn Code no admite este pedido"}}));
                }
            },
            (Some(m), None) => {
                if m == "item/started" && stuck(&mut s, &v["params"]) {
                    let message = format!("Lo detuve: el modelo repitió la misma acción {MAX_REPEATS} veces seguidas. Probá con un modelo más capaz o con un pedido más concreto.");
                    let _ = events.send(Event::Error { chat: Some(s.chat.clone()), message });
                    let _ = tx.send(json!({"id": "kravn-stuck", "method": "turn/interrupt", "params": {"threadId": v["params"]["threadId"], "turnId": v["params"]["turnId"]}}));
                }
                // Nadie va a leer lo que haga un agente después de la respuesta.
                if m == "turn/completed" && s.own(&v["params"]) {
                    let chat = s.chat.clone();
                    for (thread, h) in s.helpers.iter_mut().filter(|(_, h)| h.running) {
                        h.running = false;
                        let _ = events.send(h.show(&chat, false));
                        if let Some(turn) = h.turn.take() {
                            let _ = tx.send(json!({"id": format!("kravn-end-{thread}"), "method": "turn/interrupt", "params": {"threadId": thread, "turnId": turn}}));
                        }
                    }
                }
                notify(&mut s, m, &v["params"], &events);
            }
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

fn ask(s: &Shared, method: &str, p: &Value) -> Option<(String, String)> {
    let text = |k: &str| p[k].as_str().unwrap_or_default().to_string();
    match method {
        "item/commandExecution/requestApproval" => Some(("Ejecutar comando".into(), bare(&text("command")))),
        "item/fileChange/requestApproval" => {
            let detail = p["itemId"].as_str().and_then(|i| s.changes.get(i)).map(|c| c.iter().map(|c| format!("{}\n{}", c.0, c.2)).collect::<Vec<_>>().join("\n"));
            Some(("Modificar archivos".into(), detail.unwrap_or_else(|| text("reason"))))
        }
        "mcpServer/elicitation/request" if p["mode"] != "url" => Some((format!("Usar {}", text("serverName")), text("message"))),
        _ => None,
    }
}

fn stuck(s: &mut Shared, p: &Value) -> bool {
    let Some((title, detail)) = tool(&p["item"]) else { return false };
    let action = format!("{}{title}\n{detail}", p["threadId"]);
    if s.repeated.0 != action {
        s.repeated = (action, 0);
    }
    s.repeated.1 += 1;
    s.repeated.1 == MAX_REPEATS
}

fn notify(s: &mut Shared, method: &str, p: &Value, events: &Events) {
    let chat = s.chat.clone();
    if let ("item/started" | "item/completed", Some((thread, h))) = (method, opened(&p["item"], method == "item/completed")) {
        let _ = events.send(h.show(&chat, true));
        s.helpers.insert(thread, h);
        return;
    }
    if !s.own(p) {
        return helped(s, method, p, events);
    }
    let delta = || p["delta"].as_str().unwrap_or_default().to_string();
    let event = match method {
        "item/agentMessage/delta" => Event::Text { chat, delta: delta() },
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => Event::Thinking { chat, delta: delta() },
        // Dos mensajes seguidos del modelo son párrafos distintos.
        "item/completed" if p["item"]["type"] == "agentMessage" => Event::Text { chat, delta: "\n\n".into() },
        "item/started" | "item/completed" => {
            let item = &p["item"];
            let Some((title, detail)) = tool(item) else { return };
            let id = item["id"].as_str().unwrap_or_default().to_string();
            s.announce(item);
            let ok = !matches!(item["status"].as_str(), Some("failed" | "declined"));
            let output = item["aggregatedOutput"].as_str().or(item["error"]["message"].as_str()).map(super::clip).unwrap_or_default();
            Event::Tool { chat, id, title, detail, done: method == "item/completed", ok, about: String::new(), output }
        }
        "turn/plan/updated" => {
            let status = |s: &Value| match s.as_str() {
                Some("completed") => TaskStatus::Completed,
                Some("inProgress") => TaskStatus::InProgress,
                _ => TaskStatus::Pending,
            };
            let tasks = p["plan"].as_array().into_iter().flatten().map(|t| Task { text: t["step"].as_str().unwrap_or_default().into(), status: status(&t["status"]) });
            Event::Tasks { chat, tasks: tasks.collect() }
        }
        "thread/tokenUsage/updated" => {
            let u = &p["tokenUsage"];
            let (Some(used), Some(window)) = (u["last"]["totalTokens"].as_u64(), u["modelContextWindow"].as_u64()) else { return };
            Event::Usage { chat, used, window }
        }
        "configWarning" if p["summary"].as_str().is_some_and(exposed) && !WARNED.swap(true, Ordering::Relaxed) => {
            // Como aviso y no como error: la respuesta puede salir bien.
            Event::Tool { chat, id: "isolation".into(), title: "Aviso: el sistema no deja aislar los comandos de GPT y los modelos locales, y algunos van a fallar. Instalá `bubblewrap` y, en Ubuntu, su perfil de AppArmor.".into(), detail: String::new(), done: true, ok: true, about: String::new(), output: String::new() }
        }
        "account/rateLimits/updated" => return limits(&p["rateLimits"], events),
        "turn/completed" => {
            s.busy = false;
            s.turn = None;
            s.pending.clear();
            s.changes.clear();
            s.outside.clear();
            s.repeated = Default::default();
            if signed_out(&p["turn"]["error"]) {
                s.alive = false;
                let _ = events.send(Event::SignedOut { chat: chat.clone(), provider: s.provider });
            } else if let Some(m) = p["turn"]["error"]["message"].as_str() {
                let _ = events.send(Event::Error { chat: Some(chat.clone()), message: m.into() });
            }
            Event::Done { chat }
        }
        _ => return,
    };
    let _ = events.send(event);
}

/// El agente que acaba de abrir el modelo, con la conversación en la que trabaja.
fn opened(item: &Value, done: bool) -> Option<(String, Helper)> {
    let text = |k: &str| item[k].as_str().unwrap_or_default();
    match item["type"].as_str()? {
        "subAgentActivity" if item["kind"] == "started" && !done => {
            let name = text("agentPath").rsplit('/').next().unwrap_or_default().replace('_', " ");
            Some((text("agentThreadId").into(), Helper::new(text("agentThreadId"), &name, item["model"].as_str().unwrap_or("Codex"), String::new())))
        }
        // Así lo avisan los modelos de antes.
        "collabAgentToolCall" if item["tool"] == "spawnAgent" && done => {
            let thread = item["receiverThreadIds"][0].as_str()?;
            let name = crate::peers::title(text("prompt"));
            Some((thread.into(), Helper::new(thread, &name, item["model"].as_str().unwrap_or("Codex"), text("prompt").into())))
        }
        _ => None,
    }
}

/// Lo que hace un agente va en su línea: ni se mezcla con la respuesta ni la termina.
fn helped(s: &mut Shared, method: &str, p: &Value, events: &Events) {
    let (chat, item) = (s.chat.clone(), &p["item"]);
    let step = if method == "item/started" { tool(item) } else { None };
    if method == "item/started" {
        s.announce(item);
    }
    let Some(h) = p["threadId"].as_str().and_then(|t| s.helpers.get_mut(t)) else { return };
    let mut ok = true;
    match method {
        // También cuando le dan otra tarea.
        "turn/started" => (h.turn, h.running) = (p["turn"]["id"].as_str().map(Into::into), true),
        "item/completed" if item["type"] == "agentMessage" => return h.answer = item["text"].as_str().unwrap_or_default().into(),
        // Sus cambios se ven y se cuentan como los demás.
        "item/completed" if item["type"] == "fileChange" => {
            let Some((title, detail)) = tool(item) else { return };
            let ok = !matches!(item["status"].as_str(), Some("failed" | "declined"));
            let _ = events.send(Event::Tool { chat, id: item["id"].as_str().unwrap_or_default().into(), title, detail, done: true, ok, about: String::new(), output: String::new() });
            return;
        }
        "item/started" => match step {
            Some((title, detail)) => h.step(&title, &detail),
            None => return,
        },
        "turn/completed" => {
            if let Some(m) = p["turn"]["error"]["message"].as_str() {
                h.answer = m.into();
            }
            ok = matches!(p["turn"]["status"].as_str(), None | Some("completed"));
            (h.running, h.turn) = (false, None);
        }
        _ => return,
    }
    let _ = events.send(h.show(&chat, ok));
}

/// Codex avisa que Linux no deja aislar los comandos. Si solo falta el `bubblewrap` del sistema usa el que trae, que
/// funciona salvo donde AppArmor lo impide, como en Ubuntu.
fn exposed(warning: &str) -> bool {
    let blocked = || std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").is_ok_and(|t| t.trim() == "1");
    warning.contains("bubblewrap") && (warning.contains("namespaces") || blocked())
}

fn signed_out(error: &Value) -> bool {
    let info = &error["codexErrorInfo"];
    info == "unauthorized" || info.as_object().is_some_and(|o| o.values().any(|v| v["httpStatusCode"] == 401))
}

/// Las partes del plan, con lo consumido.
pub(crate) fn windows(r: &Value) -> Vec<Limit> {
    let one = |w: &Value| {
        let name = match w["windowDurationMins"].as_u64() {
            Some(m) if m >= 10_000 => "Semana".into(),
            Some(m) if m >= 1440 => format!("{} días", m / 1440),
            Some(m) => format!("{} horas", m.div_ceil(60)),
            None => "Plan".into(),
        };
        Some(Limit { name, percent: w["usedPercent"].as_f64()? as u32, resets: w["resetsAt"].as_u64() })
    };
    ["primary", "secondary"].iter().filter_map(|k| one(&r[k])).collect()
}

fn limits(r: &Value, events: &Events) {
    let limits = windows(r);
    if !limits.is_empty() {
        let _ = events.send(Event::Limits { provider: ProviderId::Codex, limits });
    }
}

fn proposed((path, kind, diff): &(String, String, String)) -> Option<Proposed> {
    let before = std::fs::read(path).map(String::from_utf8).unwrap_or(Ok(String::new())).ok()?;
    let after = match kind.as_str() {
        "add" => diff.clone(),
        "delete" => String::new(),
        _ => crate::snapshots::apply(&before, diff)?,
    };
    Some(Proposed { path: path.clone(), before, after })
}

/// Una terminal de inicio de sesión rearma el PATH y taparía el Python del proyecto.
fn python() -> Vec<String> {
    let (Ok(env), Ok(path)) = (std::env::var("VIRTUAL_ENV"), std::env::var("PATH")) else { return vec![] };
    let set = format!("shell_environment_policy.set={{VIRTUAL_ENV={},PATH={}}}", json!(env), json!(path));
    ["-c", "allow_login_shell=false", "-c", &set].map(String::from).into()
}

/// Codex corre todo con una terminal, como `/bin/zsh -lc '…'` o `powershell.exe -Command '…'`: se muestra solo lo de adentro.
fn bare(command: &str) -> String {
    let inner = || {
        let mut parts = shlex::split(command)?;
        let inside = parts.pop()?;
        let (shell, flags) = parts.split_first()?;
        let shell = shell.rsplit(['/', '\\']).next()?.to_lowercase();
        let known = matches!(shell.strip_suffix(".exe").unwrap_or(&shell), "zsh" | "bash" | "sh" | "pwsh" | "powershell" | "cmd");
        let (last, before) = flags.split_last()?;
        let plain = matches!(last.as_str(), "-lc" | "-c" | "-Command" | "/c") && before.iter().all(|f| f == "-NoProfile");
        let inside = inside.strip_prefix("try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\n").map(Into::into).unwrap_or(inside);
        (known && plain).then_some(inside)
    };
    inner().unwrap_or_else(|| command.into())
}

fn tool(item: &Value) -> Option<(String, String)> {
    let text = |k: &str| item[k].as_str().unwrap_or_default().to_string();
    match item["type"].as_str()? {
        "commandExecution" => {
            Some(("Comando".into(), bare(&text("command"))))
        }
        "fileChange" => {
            let changes = item["changes"].as_array()?;
            let detail = changes
                .iter()
                .map(|c| format!("{}\n{}", c["path"].as_str().unwrap_or_default(), c["diff"].as_str().unwrap_or_default()))
                .collect::<Vec<_>>()
                .join("\n");
            Some(("Cambios en archivos".into(), detail))
        }
        "mcpToolCall" => Some((format!("{} · {}", text("server"), text("tool")), item["arguments"].to_string())),
        "contextCompaction" => Some((super::COMPACTED.into(), super::COMPACTED_DETAIL.into())),
        "webSearch" => Some(("Búsqueda web".into(), text("query"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_command_is_shown() {
        for (command, shown) in [
            ("/bin/zsh -lc 'echo x'", "echo x"),
            ("/usr/bin/bash -c ls", "ls"),
            (r#"/bin/zsh -lc "echo 'a b' \"c\"""#, r#"echo 'a b' "c""#),
            (r#""C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -NoProfile -Command "Write-Output 'hola'""#, "Write-Output 'hola'"),
            (r#""C:\\WINDOWS\\system32\\cmd.exe" /c "dir \"C:\\x y\"""#, r#"dir "C:\x y""#),
            ("rm x", "rm x"),
            ("bash script.sh", "bash script.sh"),
            ("python -c 'print(1)'", "python -c 'print(1)'"),
        ] {
            assert_eq!(bare(command), shown);
        }
    }

    #[test]
    fn only_project_files_count_as_edits() {
        let (dir, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&out, dir.path().join("enlace")).unwrap();
        #[cfg(windows)]
        assert!(!inside(dir.path(), out.path()) && !inside(dir.path(), "GIT~1/config".as_ref()) && !inside(dir.path(), ".git./config".as_ref()));
        for (path, ok) in [("a.txt", true), ("nueva/b.txt", true), ("../x", false), ("/etc/hosts", false), ("enlace/x", cfg!(windows)), (".git/config", false), ("sub/.claude/settings.json", false)] {
            assert_eq!(inside(dir.path(), path.as_ref()), ok, "{path}");
        }
        assert!(inside(dir.path(), &dir.path().join("a.txt")));
    }
}
