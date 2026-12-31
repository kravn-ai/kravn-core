//! Conector para el programa oficial `claude`, sin modificar, con la sesión del usuario.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use kravn_protocol::{Choice, Decision, Event, Limit, Mode, Proposed, ProviderId, Question};
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::mpsc;

use super::cut::{self, Cut};
use super::{Changed, Events, Helper, Session, Turn};
use crate::host;
use crate::process::JsonProcess;

const MODE: &str = "kravn-mode";
pub(crate) const COMMAND: &str = "Ejecutar comando";

pub struct Claude {
    bin: PathBuf,
    events: Events,
    conn: Option<Conn>,
    session: Session,
    home: PathBuf,
    /// Agentes que se cortaron y el modelo todavía no lo sabe.
    cut: Vec<Cut>,
}

struct Conn {
    proc: JsonProcess,
    shared: Arc<Mutex<Shared>>,
    config: Config,
}

/// Cambiar cualquiera de estos valores reinicia el programa y retoma la conversación.
type Config = (String, Mode, Option<String>, bool, bool);

fn config(t: &Turn) -> Config {
    (t.model.clone(), t.mode, t.effort.clone(), t.ultracode, t.context.computer())
}

#[derive(Default)]
struct Shared {
    chat: String,
    alive: bool,
    busy: bool,
    /// id de permiso → herramienta y su entrada original.
    pending: HashMap<String, (String, Value)>,
    /// El usuario pasó a "Sin permisos" con el programa ya abierto en otro modo: Kravn aprueba por él.
    free: bool,
    /// El programa no aceptó el modo nuevo: el próximo pedido lo reinicia.
    stale: bool,
    /// Donde están las reglas del usuario.
    project: PathBuf,
    /// Título, detalle y para qué es cada acción en curso.
    tools: HashMap<String, (String, String, String)>,
    /// Lugar ocupado y total de la memoria del modelo.
    used: u64,
    window: u64,
    cwd: PathBuf,
    compacting: Option<String>,
    /// Contestó que falta iniciar sesión.
    signed_out: bool,
    home: PathBuf,
    /// Los agentes que trabajan, por la acción que los abrió o los retomó.
    helpers: HashMap<String, Helper>,
    /// Contestó, pero hay agentes trabajando: cuando terminan, sigue solo.
    waiting: bool,
    /// Lo frenó el usuario.
    stopped: bool,
}

/// Cuánto se espera a que siga cuando terminó el último agente.
const RESUMES: Duration = if cfg!(test) { Duration::from_millis(200) } else { Duration::from_secs(20) };

impl Claude {
    pub fn new(bin: PathBuf, home: PathBuf, events: Events, session: Session) -> Self {
        Claude { bin, home, events, conn: None, session, cut: vec![] }
    }

    pub async fn send(&mut self, turn: Turn) -> Result<()> {
        if let Some(c) = &self.conn {
            let mut s = c.shared.lock().unwrap();
            if s.busy {
                bail!("Todavía hay una respuesta en curso");
            }
            s.free = false;
            let same = s.alive && !s.stale && c.config == config(&turn);
            drop(s);
            if !same {
                self.conn = None;
            }
        }
        let past = turn.past.as_ref().filter(|_| turn.fork.is_none() && self.session.lock().unwrap().is_none());
        if self.conn.is_none() {
            // Lo que dejó andando el programa anterior ya no corre, y el modelo puede no saberlo.
            let before = self.session.lock().unwrap().clone().and_then(|id| cut::transcript(&self.home, &id));
            self.cut = before.map(|f| cut::unfinished(&f)).unwrap_or_default();
            self.conn = Some(self.connect(&turn)?);
        }
        let mut content = vec![json!({"type": "text", "text": crate::attach::with_files(&turn.text, &turn.attachments)})];
        if let Some(past) = past {
            content.insert(0, json!({"type": "text", "text": past}));
        }
        // Un comando va solo: el aviso espera al próximo mensaje.
        if !self.cut.is_empty() && !turn.text.starts_with('/') {
            let gone = std::mem::take(&mut self.cut);
            content.push(json!({"type": "text", "text": cut::notice(&gone)}));
            for c in &gone {
                let mut h = Helper::new(&format!("{}-cut-{}", c.id, crate::peers::now()), &c.name, "Claude", String::new());
                h.running = false;
                let _ = self.events.send(h.show(&turn.chat, false));
            }
            let names: Vec<&str> = gone.iter().map(|c| c.name.as_str()).collect();
            let title = format!("Aviso: se cortaron agentes sin terminar, y el modelo ya lo sabe: {}", names.join(", "));
            let _ = self.events.send(Event::Tool { chat: turn.chat.clone(), id: format!("cut-{}", crate::peers::now()), title, detail: String::new(), done: true, ok: true, about: String::new(), output: String::new() });
        }
        for i in crate::attach::images(&turn.attachments)? {
            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": i.media_type, "data": i.data}}));
        }
        let conn = self.conn.as_ref().context("sin conexión")?;
        {
            let mut s = conn.shared.lock().unwrap();
            (s.busy, s.waiting, s.stopped) = (true, false, false);
        }
        conn.proc.send(json!({"type": "user", "message": {"role": "user", "content": content}}))
    }

    fn connect(&self, turn: &Turn) -> Result<Conn> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .args(["--include-partial-messages", "--permission-prompt-tool", "stdio", "--model", &turn.model])
            .args(["--permission-mode", permission_mode(turn.mode)])
            .current_dir(&turn.cwd);
        let mut files = vec![];
        let mut blocked: Vec<String> = vec![];
        let ours = turn.context.mcp.iter().any(|s| s.name == host::SERVER);
        if ours {
            // La de Claude Code no ve las sesiones de otros modelos; la de Kravn muestra todas.
            blocked.push(crate::peers::LIST.into());
        }
        blocked.extend(turn.context.agents.blocked.iter().map(|a| format!("Agent({a})")));
        if !blocked.is_empty() {
            cmd.args(["--disallowedTools", &blocked.join(",")]);
        }
        if let Some(agents) = &turn.context.agents.native {
            pass(&mut cmd, &mut files, "--agents", agents)?;
        }
        if let Some(tools) = &turn.tools {
            cmd.args(["--tools", &tools.join(",")]);
        }
        if ours {
            // El agente pide sus propios permisos.
            let computer = if turn.context.computer() { format!(",mcp__{}", crate::mcp::COMPUTER) } else { String::new() };
            cmd.args(["--allowedTools", &format!("mcp__{}{computer}", host::SERVER)]);
        }
        if let Some(id) = self.session.lock().unwrap().as_deref() {
            cmd.args(["--resume", id]);
        } else if let Some(id) = &turn.fork {
            cmd.args(["--resume", id, "--fork-session"]);
        }
        if std::env::var_os("KRAVN_SUGGESTIONS").is_some() && !turn.chat.starts_with(kravn_protocol::ASIDE) {
            cmd.args(["--prompt-suggestions", "true"]);
        }
        if turn.mode == Mode::Bypass {
            cmd.arg("--allow-dangerously-skip-permissions");
        }
        if let Some(e) = &turn.effort {
            cmd.args(["--effort", e]);
        }
        let mut settings = json!({});
        if turn.ultracode {
            settings["ultracode"] = json!(true);
        }
        if let Some(dir) = &turn.context.memory {
            settings["autoMemoryDirectory"] = json!(dir);
        }
        if !turn.context.text.is_empty() {
            pass(&mut cmd, &mut files, if cfg!(windows) { "--append-system-prompt-file" } else { "--append-system-prompt" }, &turn.context.text)?;
        }
        if let Some(file) = crate::mcp::for_claude(&turn.context.mcp)? {
            cmd.arg("--mcp-config").arg(file.path());
            files.push(file);
        }
        if settings != json!({}) {
            pass(&mut cmd, &mut files, "--settings", &settings.to_string())?;
        }
        clean_env(&mut cmd);
        let (proc, rx) = JsonProcess::spawn(cmd)?;
        let shared = Arc::new(Mutex::new(Shared {
            chat: turn.chat.clone(),
            alive: true,
            project: turn.guard.as_ref().map_or(turn.cwd.clone(), |g| g.project.clone()),
            cwd: turn.cwd.clone(),
            home: self.home.clone(),
            ..Shared::default()
        }));
        tokio::spawn(read_loop(rx, proc.sender(), shared.clone(), self.session.clone(), self.events.clone(), files));
        Ok(Conn { proc, shared, config: config(turn) })
    }

    pub fn steer(&mut self, text: &str) -> bool {
        let Some(conn) = self.conn.as_ref().filter(|c| { let s = c.shared.lock().unwrap(); s.busy && s.alive }) else { return false };
        conn.proc.send(json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})).is_ok()
    }

    pub fn decide(&mut self, id: &str, decision: Decision) -> Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let Some((_, input)) = conn.shared.lock().unwrap().pending.remove(id) else { return Ok(()) };
        let response = match decision {
            Decision::Allow => allow(input),
            Decision::Deny => json!({"behavior": "deny", "message": "El usuario rechazó esta acción."}),
        };
        conn.proc.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}}))
    }

    pub fn answer(&mut self, id: &str, answers: Option<&[Vec<String>]>) -> Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let Some((_, mut input)) = conn.shared.lock().unwrap().pending.remove(id) else { return Ok(()) };
        let response = match answers {
            Some(answers) => {
                let asked: Vec<String> = input["questions"].as_array().into_iter().flatten().map(|q| q["question"].as_str().unwrap_or_default().into()).collect();
                input["answers"] = asked.into_iter().zip(answers).map(|(q, a)| (q, json!(a.join(", ")))).collect::<serde_json::Map<_, _>>().into();
                json!({"behavior": "allow", "updatedInput": input})
            }
            None => json!({"behavior": "deny", "message": "El usuario prefirió no contestar. Seguí con lo que te parezca mejor y decile qué elegiste."}),
        };
        conn.proc.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}}))
    }

    pub fn set_mode(&mut self, mode: Mode) -> Changed {
        let mut settled = vec![];
        let Some(conn) = &mut self.conn else { return Changed { applied: true, settled } };
        // Este programa solo entra en "Sin permisos" si arrancó así: hasta el próximo pedido, aprueba Kravn.
        let free = mode == Mode::Bypass && conn.config.1 != Mode::Bypass;
        let native = if free { Mode::AcceptEdits } else { mode };
        conn.config.1 = native;
        let request = json!({"subtype": "set_permission_mode", "mode": permission_mode(native)});
        let applied = conn.proc.send(json!({"type": "control_request", "request_id": MODE, "request": request})).is_ok();
        {
            let mut s = conn.shared.lock().unwrap();
            s.free = free;
            if free {
                settled = s.pending.iter().filter(|(_, (name, input))| s.allows(name, input)).map(|(id, _)| id.clone()).collect();
            }
        }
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
        match &self.conn {
            Some(c) if c.shared.lock().unwrap().busy => {
                let mut s = c.shared.lock().unwrap();
                s.stopped = true;
                s.end_helpers(&c.proc.sender(), &self.events);
                // Ya había contestado: no hay nada más que interrumpir.
                if std::mem::take(&mut s.waiting) {
                    s.busy = false;
                    let _ = self.events.send(Event::Done { chat: s.chat.clone() });
                    return Ok(());
                }
                c.proc.send(json!({"type": "control_request", "request_id": "kravn-stop", "request": {"subtype": "interrupt"}}))
            }
            _ => Ok(()),
        }
    }
}

/// Si Kravn se abrió desde otra sesión de Claude Code, no heredar su estado.
/// El nombre de una parte del plan.
pub(crate) fn window(key: &str) -> String {
    match key {
        "five_hour" => "5 horas".into(),
        "seven_day" => "Semana".into(),
        k => k.strip_prefix("seven_day_").map_or(k.into(), |m| format!("Semana, {m}")).replace('_', " "),
    }
}

pub fn clean_env(cmd: &mut Command) {
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if k == "CLAUDECODE" || k == "CLAUDE_EFFORT" || (k.starts_with("CLAUDE_CODE_") && !k.starts_with("CLAUDE_CODE_USE_")) {
            cmd.env_remove(k.as_ref());
        }
    }
}

impl Shared {
    /// El agente que dio este paso.
    fn helper(&mut self, parent: &str) -> Option<&mut Helper> {
        self.helpers.iter_mut().find(|(id, h)| *id == parent || h.opener.as_deref() == Some(parent)).map(|(_, h)| h)
    }

    fn finish(&mut self, id: &str, ok: bool, answer: Option<String>, events: &Events) {
        let Some(mut h) = self.helpers.remove(id) else { return };
        h.running = false;
        if let Some(a) = answer.filter(|a| !a.trim().is_empty()) {
            h.answer = a;
        }
        let _ = events.send(h.show(&self.chat, ok));
    }

    fn end_helpers(&mut self, tx: &mpsc::UnboundedSender<Value>, events: &Events) {
        for id in self.helpers.keys().cloned().collect::<Vec<_>>() {
            if let Some(task) = self.helpers[&id].turn.clone() {
                let _ = tx.send(json!({"type": "control_request", "request_id": format!("kravn-end-{task}"), "request": {"subtype": "stop_task", "task_id": task}}));
            }
            self.finish(&id, false, None, events);
        }
    }

    /// Las reglas del usuario que piden confirmar siguen valiendo.
    fn allows(&self, tool: &str, input: &Value) -> bool {
        self.free && tool != "AskUserQuestion" && !crate::guard::restricted(&self.project, &self.cwd, tool, input)
    }
}

fn allow(input: Value) -> Value {
    json!({"behavior": "allow", "updatedInput": input})
}

fn permission_mode(mode: Mode) -> &'static str {
    match mode {
        Mode::Ask => "default",
        Mode::AcceptEdits => "acceptEdits",
        Mode::Plan => "plan",
        Mode::Auto => "auto",
        Mode::Bypass => "bypassPermissions",
    }
}

/// Un argumento que puede ser largo. En Windows va en un archivo: ahí toda la línea no puede pasar de 32.000 letras.
fn pass(cmd: &mut Command, files: &mut Vec<tempfile::NamedTempFile>, name: &str, value: &str) -> Result<()> {
    if cfg!(windows) {
        let file = tempfile::Builder::new().prefix("kravn-").suffix(if value.starts_with('{') { ".json" } else { ".md" }).tempfile()?;
        std::fs::write(file.path(), value)?;
        cmd.arg(name).arg(file.path());
        files.push(file);
    } else {
        cmd.args([name, value]);
    }
    Ok(())
}

async fn read_loop(
    mut rx: mpsc::UnboundedReceiver<Value>,
    tx: mpsc::UnboundedSender<Value>,
    shared: Arc<Mutex<Shared>>,
    session: Arc<Mutex<Option<String>>>,
    events: Events,
    mut files: Vec<tempfile::NamedTempFile>,
) {
    loop {
        let settled = { let s = shared.lock().unwrap(); s.waiting && s.helpers.is_empty() };
        let v = tokio::select! {
            v = rx.recv() => match v {
                Some(v) => v,
                None => break,
            },
            // Terminaron todos y no tuvo nada que agregar.
            _ = tokio::time::sleep(RESUMES), if settled => {
                let mut s = shared.lock().unwrap();
                if std::mem::take(&mut s.waiting) {
                    s.busy = false;
                    let _ = events.send(Event::Done { chat: s.chat.clone() });
                }
                continue;
            }
        };
        // El programa ya leyó su configuración. Puede tener claves: se borra enseguida.
        files.clear();
        if let Some(id) = v["session_id"].as_str() {
            *session.lock().unwrap() = Some(id.into());
        }
        let mut s = shared.lock().unwrap();
        let chat = s.chat.clone();
        // Lo que hacen los subagentes no se mezcla con la respuesta principal.
        let main = v["parent_tool_use_id"].is_null();
        let parent = v["parent_tool_use_id"].as_str().unwrap_or_default().to_string();
        match v["type"].as_str().unwrap_or_default() {
            // El usuario lo frenó y arranca igual, para comentar que se cortaron sus agentes: se queda quieto.
            "stream_event" | "assistant" | "result" if s.stopped && !s.busy => {
                if v["event"]["type"] == "message_start" {
                    let _ = tx.send(json!({"type": "control_request", "request_id": "kravn-stop", "request": {"subtype": "interrupt"}}));
                }
            }
            "stream_event" if main => {
                s.waiting = false;
                if v["event"]["type"] == "content_block_stop" {
                    let _ = events.send(Event::Text { chat, delta: "\n\n".into() });
                    continue;
                }
                let d = &v["event"]["delta"];
                if let Some(t) = d["text"].as_str() {
                    let _ = events.send(Event::Text { chat, delta: t.into() });
                } else if let Some(t) = d["thinking"].as_str() {
                    let _ = events.send(Event::Thinking { chat, delta: t.into() });
                }
            }
            "assistant" => {
                // Siguió solo: desde acá termina con su propio "result", por más que tarde un comando o un permiso.
                s.waiting &= !main;
                s.signed_out |= v["error"] == "authentication_failed";
                let u = &v["message"]["usage"];
                if main && u.is_object() {
                    s.used = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"].iter().filter_map(|k| u[k].as_u64()).sum();
                    if s.window > 0 {
                        let _ = events.send(Event::Usage { chat: chat.clone(), used: s.used, window: s.window });
                    }
                }
                if let (Some(h), Some(t)) = (s.helper(&parent), v["message"]["content"].as_array().and_then(|c| c.iter().rev().find_map(|c| c["text"].as_str()))) {
                    h.answer = t.into();
                }
                for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_use") {
                    let id = c["id"].as_str().unwrap_or_default().to_string();
                    let (title, detail) = describe(c["name"].as_str().unwrap_or_default(), &c["input"]);
                    let about = c["input"]["description"].as_str().filter(|_| c["name"] == "Bash").unwrap_or_default().to_string();
                    if matches!(c["name"].as_str(), Some("Agent" | "Task")) {
                        let text = |k: &str| c["input"][k].as_str().unwrap_or_default();
                        let h = Helper::new(&id, text("description"), c["input"]["subagent_type"].as_str().unwrap_or("Claude"), text("prompt").into());
                        let _ = events.send(h.show(&chat, true));
                        s.helpers.insert(id, h);
                        continue;
                    }
                    // Lo de un agente va en su línea. Sus cambios, además, se ven y se cuentan como los demás.
                    if let Some(h) = s.helper(&parent) {
                        h.step(&title, &detail);
                        let _ = events.send(h.show(&chat, true));
                        if !matches!(c["name"].as_str(), Some("Write" | "Edit")) {
                            continue;
                        }
                    }
                    s.tools.insert(id.clone(), (title.clone(), detail.clone(), about.clone()));
                    let _ = events.send(Event::Tool { chat: chat.clone(), id, title, detail, done: false, ok: true, about, output: String::new() });
                }
            }
            "user" => {
                for c in v["message"]["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "tool_result") {
                    let id = c["tool_use_id"].as_str().unwrap_or_default().to_string();
                    // En segundo plano solo avisa que arrancó: termina con su propio aviso.
                    let text = result(&c["content"]);
                    // El mensaje que retoma a un agente también da un resultado: no es el del agente.
                    if s.helpers.contains_key(&id) && !s.tools.contains_key(&id) && !text.starts_with("Async agent launched") {
                        s.finish(&id, c["is_error"] != true, Some(text), &events);
                        continue;
                    }
                    let Some((title, detail, about)) = s.tools.remove(&id) else { continue };
                    let ok = c["is_error"] != true;
                    // Lo que leyó de un archivo ya está en el archivo.
                    let output = if title == COMMAND || !ok { super::clip(&result(&c["content"])) } else { String::new() };
                    let _ = events.send(Event::Tool { chat: chat.clone(), id, title, detail, done: true, ok, about, output });
                }
            }
            "control_request" => {
                let id = v["request_id"].as_str().unwrap_or_default().to_string();
                let r = &v["request"];
                if r["subtype"] == "can_use_tool" {
                    let name = r["tool_name"].as_str().unwrap_or_default();
                    if s.allows(name, &r["input"]) {
                        let _ = tx.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": allow(r["input"].clone())}}));
                        continue;
                    }
                    s.pending.insert(id.clone(), (name.into(), r["input"].clone()));
                    if name == "AskUserQuestion" {
                        let _ = events.send(Event::Question { chat, id, questions: questions(&r["input"]) });
                        continue;
                    }
                    let (title, detail) = describe(name, &r["input"]);
                    let files = proposed(name, &r["input"], &s.cwd).into_iter().collect();
                    let _ = events.send(Event::Permission { chat, id, title, detail, files });
                } else {
                    let _ = tx.send(json!({"type": "control_response", "response": {"subtype": "error", "request_id": id, "error": "Kravn Code no admite este pedido"}}));
                }
            }
            "control_response" if v["response"]["request_id"] == MODE && v["response"]["subtype"] == "error" => {
                s.stale = true;
                let _ = events.send(super::late(&chat));
            }
            "control_cancel_request" => {
                let id = v["request_id"].as_str().unwrap_or_default().to_string();
                if s.pending.remove(&id).is_some() {
                    let _ = events.send(Event::Settled { chat, id });
                }
            }
            "system" if v["subtype"] == "status" && (v["status"] == "compacting" || v["compact_result"].is_string()) => {
                let done = v["status"] != "compacting";
                let fresh = v["uuid"].as_str().unwrap_or("compact").to_string();
                let id = if done { s.compacting.take().unwrap_or(fresh) } else { s.compacting.insert(fresh).clone() };
                let ok = !done || v["compact_result"] == "success";
                let detail = v["compact_error"].as_str().filter(|_| !ok).unwrap_or(super::COMPACTED_DETAIL).to_string();
                let _ = events.send(Event::Tool { chat: s.chat.clone(), id, title: super::COMPACTED.into(), detail, done, ok, about: String::new(), output: String::new() });
            }
            "system" if v["subtype"] == "task_started" => {
                let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                let (id, task) = (text("tool_use_id"), text("task_id"));
                if let Some(h) = s.helpers.get_mut(&id) {
                    h.turn = Some(task);
                } else if v["task_type"] == "local_agent" && !id.is_empty() && !s.helpers.values().any(|h| h.turn.as_ref() == Some(&task)) {
                    // Retomó con un mensaje a uno que había terminado o que se cortó.
                    let kind = v["subagent_type"].as_str().unwrap_or("Claude");
                    let mut h = Helper::new(&id, &text("description"), kind, text("prompt"));
                    h.opener = v["session_id"].as_str().and_then(|session| cut::opener(&s.home, session, &task));
                    h.turn = Some(task);
                    let _ = events.send(h.show(&chat, true));
                    s.helpers.insert(id, h);
                }
            }
            // La lista de lo que sigue en segundo plano: por si uno terminó sin avisar.
            "system" if v["subtype"] == "background_tasks_changed" => {
                let live: Vec<&str> = v["tasks"].as_array().into_iter().flatten().filter_map(|t| t["task_id"].as_str()).collect();
                let mut gone = vec![];
                for (id, h) in &mut s.helpers {
                    let here = h.turn.as_deref().is_some_and(|t| live.contains(&t));
                    if h.listed && !here {
                        gone.push(id.clone());
                    }
                    h.listed |= here;
                }
                gone.iter().for_each(|id| s.finish(id, true, None, &events));
            }
            "system" if v["subtype"] == "task_notification" => {
                let id = v["tool_use_id"].as_str().unwrap_or_default().to_string();
                s.finish(&id, v["status"] == "completed", None, &events);
            }
            "prompt_suggestion" => {
                if let Some(text) = v["suggestion"].as_str().filter(|t| !t.trim().is_empty()) {
                    let _ = events.send(Event::Suggestion { chat, text: text.trim().into() });
                }
            }
            "rate_limit_event" => {
                let limits = v["rate_limit_info"]["unifiedWindows"].as_object().into_iter().flatten().filter_map(|(k, w)| {
                    Some(Limit { name: window(k), percent: (w["utilization"].as_f64()? * 100.0).round() as u32, resets: w["resetsAt"].as_u64() })
                });
                let limits: Vec<Limit> = limits.collect();
                if !limits.is_empty() {
                    let _ = events.send(Event::Limits { provider: ProviderId::Claude, limits });
                }
            }
            // Al retomar una conversación con agentes cortados, primero cierra ese aviso sin que el modelo conteste nada.
            "result" if v["origin"]["kind"] == "task-notification" && v["num_turns"] == 0 => {}
            "result" => {
                if s.stopped {
                    s.end_helpers(&tx, &events);
                }
                s.waiting = !s.helpers.is_empty() && s.busy && !s.signed_out;
                s.busy = s.waiting;
                // Puede incluir un modelo auxiliar: el principal es el que más leyó.
                let read = |m: &&Value| ["inputTokens", "cacheReadInputTokens", "cacheCreationInputTokens"].iter().filter_map(|k| m[k].as_u64()).sum::<u64>();
                if let Some(w) = v["modelUsage"].as_object().and_then(|m| m.values().max_by_key(read)).and_then(|m| m["contextWindow"].as_u64()) {
                    s.window = w;
                    let _ = events.send(Event::Usage { chat: chat.clone(), used: s.used, window: w });
                }
                // Los que quedan son de sus agentes, que siguen esperando.
                if !s.waiting {
                    s.pending.clear();
                }
                if std::mem::take(&mut s.signed_out) {
                    // Este programa ya leyó la sesión vieja: el próximo pedido abre otro.
                    s.alive = false;
                    let _ = events.send(Event::SignedOut { chat: chat.clone(), provider: ProviderId::Claude });
                } else if v["is_error"] == true {
                    let message = v["result"].as_str().unwrap_or("Claude Code terminó con un error").to_string();
                    let _ = events.send(Event::Error { chat: Some(chat.clone()), message });
                }
                if !s.waiting {
                    let _ = events.send(Event::Done { chat });
                }
            }
            _ => {}
        }
    }
    let mut s = shared.lock().unwrap();
    s.alive = false;
    s.pending.clear();
    if std::mem::take(&mut s.busy) {
        let _ = events.send(Event::Error { chat: Some(s.chat.clone()), message: "El programa se cerró. Podés volver a escribir para retomar.".into() });
        let _ = events.send(Event::Done { chat: s.chat.clone() });
    }
}

/// Las preguntas tienen el mismo formato en la herramienta de Claude Code y en la de Kravn.
pub fn questions(input: &Value) -> Vec<Question> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let choices = |q: &Value| q["options"].as_array().into_iter().flatten().map(|o| Choice { label: o["label"].as_str().or(o.as_str()).unwrap_or_default().into(), description: text(&o["description"]) }).collect();
    let all = input["questions"].as_array().into_iter().flatten();
    all.map(|q| Question { header: text(&q["header"]), text: text(&q["question"]), options: choices(q), multiple: q["multiSelect"] == true }).collect()
}

/// Cómo quedaría el archivo, para verlo en el editor antes de aprobar.
fn proposed(name: &str, input: &Value, cwd: &std::path::Path) -> Option<Proposed> {
    let path = cwd.join(input["file_path"].as_str()?);
    let before = std::fs::read(&path).map(String::from_utf8).unwrap_or(Ok(String::new())).ok()?;
    let after = match name {
        "Write" => input["content"].as_str()?.to_string(),
        "Edit" => {
            let (old, new) = (input["old_string"].as_str()?, input["new_string"].as_str()?);
            if !old.is_empty() && !before.contains(old) {
                return None;
            }
            if input["replace_all"] == true { before.replace(old, new) } else { before.replacen(old, new, 1) }
        }
        _ => return None,
    };
    Some(Proposed { path: path.display().to_string(), before, after })
}

/// Lo que devolvió una herramienta: un texto o varios bloques.
fn result(content: &Value) -> String {
    let blocks = content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
    content.as_str().map_or(blocks, Into::into).replace("<tool_use_error>", "").replace("</tool_use_error>", "")
}

pub(crate) fn describe(name: &str, input: &Value) -> (String, String) {
    let text = |k: &str| input[k].as_str().unwrap_or_default().to_string();
    let prefixed = |t: &str, sign: &str| t.lines().map(|l| format!("{sign}{l}")).collect::<Vec<_>>().join("\n");
    match name {
        "Bash" => (COMMAND.into(), text("command")),
        "Write" => (format!("Escribir {}", text("file_path")), prefixed(&text("content"), "+")),
        "Edit" => (
            format!("Editar {}", text("file_path")),
            format!("{}\n{}", prefixed(&text("old_string"), "-"), prefixed(&text("new_string"), "+")),
        ),
        "ExitPlanMode" => ("Aprobar el plan y empezar".into(), text("plan")),
        "AskUserQuestion" => ("Pregunta".into(), questions(input).into_iter().map(|q| q.text).collect::<Vec<_>>().join("\n")),
        "Read" => (format!("Leer {}", text("file_path")), String::new()),
        _ => (name.into(), serde_json::to_string_pretty(input).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Talk { to: mpsc::UnboundedSender<Value>, events: mpsc::UnboundedReceiver<Event>, shared: Arc<Mutex<Shared>>, _back: mpsc::UnboundedReceiver<Value> }

    /// Contestó y quedó un agente trabajando.
    fn waiting_for_an_agent() -> Talk {
        let shared = Arc::new(Mutex::new(Shared { chat: "c".into(), alive: true, busy: true, ..Shared::default() }));
        shared.lock().unwrap().helpers.insert("a1".into(), Helper::new("a1", "Partes", "Claude", String::new()));
        let ((to, rx), (back, _back), (out, events)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel(), mpsc::unbounded_channel());
        tokio::spawn(read_loop(rx, back, shared.clone(), Default::default(), out, vec![]));
        let talk = Talk { to, events, shared, _back };
        talk.say(json!({"type": "result"}));
        talk
    }

    impl Talk {
        fn say(&self, v: Value) {
            self.to.send(v).unwrap();
        }

        fn ask(&self) {
            self.say(json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm -rf x"}}}));
        }

        fn agent_ends(&self) {
            self.say(json!({"type": "system", "subtype": "task_notification", "tool_use_id": "a1", "status": "completed"}));
        }

        async fn done_in_a_while(&mut self) -> bool {
            tokio::time::sleep(RESUMES * 3).await;
            std::iter::from_fn(|| self.events.try_recv().ok()).any(|e| matches!(e, Event::Done { .. }))
        }
    }

    #[tokio::test]
    async fn a_permission_can_wait_after_the_model_went_on() {
        let mut t = waiting_for_an_agent();
        t.say(json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": "rm -rf x"}}]}}));
        t.agent_ends();
        t.ask();
        assert!(!t.done_in_a_while().await, "se dio por terminada esperando un permiso");
        assert!(t.shared.lock().unwrap().pending.contains_key("r1"));
        t.say(json!({"type": "result"}));
        assert!(t.done_in_a_while().await);
    }

    #[tokio::test]
    async fn it_ends_if_nothing_else_happens_after_the_last_agent() {
        let mut t = waiting_for_an_agent();
        t.agent_ends();
        assert!(t.done_in_a_while().await);
    }

    #[tokio::test]
    async fn the_permission_of_an_agent_outlives_the_answer() {
        let mut t = waiting_for_an_agent();
        t.ask();
        t.say(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Sigue el agente."}]}}));
        t.say(json!({"type": "result"}));
        assert!(!t.done_in_a_while().await);
        assert!(t.shared.lock().unwrap().pending.contains_key("r1"), "contestarlo ya no haría nada");
    }

    #[tokio::test]
    async fn a_permission_that_is_withdrawn_leaves_the_screen() {
        let mut t = waiting_for_an_agent();
        t.ask();
        t.say(json!({"type": "control_cancel_request", "request_id": "r1"}));
        tokio::time::sleep(RESUMES).await;
        let settled = std::iter::from_fn(|| t.events.try_recv().ok()).any(|e| matches!(e, Event::Settled { id, .. } if id == "r1"));
        assert!(settled, "el cartel queda aunque ya no sirva");
    }
}
