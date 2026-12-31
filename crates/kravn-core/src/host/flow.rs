//! Corre los agentes que pide el guion de un workflow (`workflow.rs`), muestra el avance y junta el resultado.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use kravn_protocol::{Event, ProviderId, Request};
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::{Host, Parent, View};
use crate::agents::{self, Agent, Model};
use crate::workflow::{self, Ask, Meta, Reply, Script};

/// En Claude tiene otro nombre: Claude Code trae el suyo.
pub const TOOL: &str = "Workflow";
pub const CLAUDE_TOOL: &str = "run_workflow";
/// Letras del resultado que recibe el modelo. Entero queda en el archivo.
const ANSWER: usize = 20_000;
/// Avisos del guion a la vista.
const NOTES: usize = 6;

/// Lo que comparten los agentes de un workflow.
struct Flow {
    parent: Parent,
    /// Los proveedores que el usuario vio en el permiso.
    told: BTreeSet<&'static str>,
    all: Semaphore,
    local: Semaphore,
    kids: Mutex<Vec<String>>,
    steps: UnboundedSender<(u32, String)>,
}

enum End {
    Done(Value),
    Failed(String),
    /// Un error del guion, no del agente.
    Fatal(String),
}

fn prefix(p: ProviderId) -> &'static str {
    match p {
        ProviderId::Claude => "claude",
        ProviderId::Codex => "openai",
        ProviderId::Antigravity => "gemini",
        ProviderId::Ollama => "ollama",
    }
}

/// `sonnet` a secas en un guion hecho para Claude Code: en una conversación con otro modelo es el de la conversación.
/// Quien quiere el de Claude escribe `claude/sonnet`.
pub(super) fn adapt(model: Model, text: &str, parent: ProviderId) -> Model {
    match model {
        Model::Named(ProviderId::Claude, _) if parent != ProviderId::Claude && !text.contains('/') => Model::Inherit,
        m => m,
    }
}

fn provider(model: &Model, parent: &Parent) -> ProviderId {
    match model {
        Model::Named(p, _) => *p,
        _ => parent.provider,
    }
}

/// Un agente para un pedido suelto. Los tipos que trae Claude Code no tienen archivo.
fn agent_for(home: &Path, parent: &Parent, opts: &Value, label: &str) -> Result<Agent> {
    let mut agent = match opts["agentType"].as_str() {
        None | Some("general-purpose" | "claude" | "workflow") => Agent::plain(label, None),
        Some("Explore" | "Plan") => Agent::plain(label, Some(["Read", "Glob", "Grep"].map(Into::into).into())),
        Some(name) => {
            let mut a = agents::find(home, &parent.project, name).with_context(|| format!("El guion nombra el agente `{name}`, que no existe"))?;
            if name.contains(':') {
                a.model = adapt(a.model, &a.model_text, parent.provider);
            }
            a
        }
    };
    if let Some(m) = opts["model"].as_str() {
        agent.model = adapt(agents::model(m), m, parent.provider);
    }
    if let Some(e) = opts["effort"].as_str() {
        agent.effort = Some(e.into());
    }
    Ok(agent)
}

impl Host {
    pub(super) async fn workflow(self: &Arc<Self>, input: &Value, started: impl FnOnce(String)) -> Result<String> {
        let parent = self.parent.lock().unwrap().clone();
        let home = self.factory.env.home.clone();
        let text = |k: &str| input[k].as_str().map(str::trim).filter(|t| !t.is_empty());
        if text("resumeFromRunId").is_some() {
            bail!("Kravn todavía no puede seguir un workflow cortado. Hacé la misma llamada sin `resumeFromRunId`: empieza de nuevo");
        }
        let (code, usual) = match (text("script"), text("scriptPath"), text("name")) {
            (Some(s), ..) => (s.to_string(), workflow::WRITTEN),
            (_, Some(p), _) => (std::fs::read_to_string(parent.cwd.join(p)).with_context(|| format!("No se pudo leer {p}"))?, workflow::WRITTEN),
            (.., Some(n)) => (std::fs::read_to_string(workflow::find(&home, &parent.project, n)?)?, workflow::SAVED),
            _ => bail!("Falta `script` o `name`"),
        };
        // Un modelo chico suele mandar `args` como texto.
        let args = match &input["args"] {
            Value::Null => None,
            Value::String(t) if t.trim_start().starts_with(['{', '[']) => Some(serde_json::from_str(t).unwrap_or_else(|_| json!(t))),
            v => Some(v.clone()),
        };
        let max = input["maxAgents"].as_u64().map_or(usual, |n| (n as usize).clamp(1, workflow::MOST));
        let (script, given) = tokio::task::spawn_blocking(move || Script::parse(&code).map(|s| (s, code))).await??;

        let models = models(&home, &parent, &script, &given, args.as_ref());
        let told = models.iter().map(|m| provider(&agents::model(m), &parent)).map(prefix).chain([prefix(parent.provider)]).collect::<BTreeSet<_>>();
        let id = format!("workflow-{}", self.next());
        let title = format!("Correr el workflow «{}»", script.meta.name);
        if !self.allow(&title, &summary(&script.meta, &parent, &models, max)).await {
            bail!("El usuario no autorizó este workflow. No lo intentes de nuevo ni hagas el trabajo por otro lado: preguntale cómo quiere seguir");
        }

        let (control, mut orders) = unbounded_channel();
        self.runs.lock().unwrap().insert(id.clone(), control);
        started(id.clone());
        let (steps, mut news) = unbounded_channel();
        let flow = Arc::new(Flow { told, all: Semaphore::new(workflow::AT_ONCE), local: Semaphore::new(workflow::LOCAL_AT_ONCE), kids: Mutex::default(), steps, parent });
        let mut board = Board::new(&script.meta);
        let mut run = script.run(args.as_ref(), max);
        let mut set: JoinSet<(u32, End)> = JoinSet::new();
        let show = |b: &Board, end: Option<bool>| {
            let _ = self.events.send(Event::Tool { chat: self.chat.clone(), id: id.clone(), title: b.title(), detail: b.text(), done: end.is_some(), ok: end.unwrap_or(true), about: String::new(), output: String::new() });
        };
        show(&board, None);
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let (mut open, mut dirty) = (true, false);
        let result = loop {
            tokio::select! {
                order = orders.recv() => if matches!(order, None | Some(Request::Stop { .. })) { break Err(anyhow::anyhow!("Lo detuvo el usuario")) },
                ask = run.asks.recv(), if open => {
                    dirty = true;
                    match ask {
                        Some(Ask::Agent { id, prompt, opts }) => {
                            board.add(id, &prompt, &opts);
                            set.spawn(self.clone().step(flow.clone(), home.clone(), id, prompt, opts, board.label(id)));
                        }
                        Some(other) => board.hear(other),
                        None => open = false,
                    }
                }
                Some(end) = set.join_next(), if !set.is_empty() => {
                    dirty = true;
                    let Ok((id, end)) = end else { continue };
                    let _ = run.replies.send(match end {
                        End::Done(v) => { board.end(id, None); Reply::Done(id, v) }
                        End::Failed(e) => { board.end(id, Some(e)); Reply::Done(id, Value::Null) }
                        End::Fatal(e) => Reply::Fatal(e),
                    });
                }
                Some((id, step)) = news.recv() => { board.step(id, step); dirty = true }
                _ = tick.tick() => if std::mem::take(&mut dirty) { show(&board, None) },
                r = &mut run.result => break r.unwrap_or_else(|_| Err(anyhow::anyhow!("El motor del workflow se cerró"))),
            }
        };
        self.runs.lock().unwrap().remove(&id);
        while let Ok(ask) = run.asks.try_recv() {
            // Lo que pidió sin esperar la respuesta no se lanza.
            if !matches!(ask, Ask::Agent { .. }) { board.hear(ask) }
        }
        drop(run);
        flow.all.close();
        flow.local.close();
        for kid in flow.kids.lock().unwrap().iter() {
            if let Some(tx) = self.runs.lock().unwrap().get(kid) {
                let _ = tx.send(Request::Stop { chat: self.chat.clone() });
            }
        }
        // Que cierren sus programas antes de dar el trabajo por terminado.
        let _ = tokio::time::timeout(Duration::from_secs(5), async { while set.join_next().await.is_some() {} }).await;
        board.close(result.as_ref().err().map(|e| format!("{e:#}")));
        show(&board, Some(result.is_ok()));

        let path = self.dir.path().join(format!("{id}.json"));
        let count = board.count();
        let value = match result {
            Ok(v) => v,
            Err(e) => bail!("{e:#}\n\n{count}"),
        };
        let file = json!({"name": script.meta.name, "result": value, "logs": board.notes, "agents": {"started": board.rows.len(), "failed": board.failed(), "leftOut": board.over}, "workflowProgress": board.rows.values().map(Row::json).collect::<Vec<_>>()});
        std::fs::write(&path, serde_json::to_vec_pretty(&file)?)?;
        let whole = value.as_str().map_or_else(|| serde_json::to_string_pretty(&value).unwrap_or_default(), Into::into);
        let part: String = whole.chars().take(ANSWER).collect();
        let more = if part.len() < whole.len() { "\n[Sigue. Está entero en el archivo de salida.]" } else { "" };
        let notes = if board.notes.is_empty() { String::new() } else { format!("\n\nAvisos del guion:\n{}", board.recent(30)) };
        Ok(format!("{part}{more}{notes}\n\n{count}\nArchivo de salida, con el resultado en `result`: {}", path.display()))
    }

    async fn step(self: Arc<Self>, flow: Arc<Flow>, home: std::path::PathBuf, n: u32, prompt: String, opts: Value, label: String) -> (u32, End) {
        let mut parent = flow.parent.clone();
        let agent = match agent_for(&home, &parent, &opts, &label) {
            Ok(a) => a,
            Err(e) => return (n, End::Fatal(format!("{e:#}"))),
        };
        if let Model::Unknown(m) = &agent.model {
            return (n, End::Fatal(format!("Kravn no conoce el modelo `{m}`. Usá claude/…, openai/…, gemini/… u ollama/…, o ninguno para el de la conversación")));
        }
        let provider = provider(&agent.model, &parent);
        if !flow.told.contains(prefix(provider)) && !self.free() {
            // El usuario autorizó otra cosa: el texto podría salir de la computadora sin que lo sepa.
            return (n, End::Fatal(format!("El guion usa un modelo de `{}` que no estaba en el permiso. Escribilo directo en `model`, como `{0}/…`", prefix(provider))));
        }
        let stopped = || (n, End::Failed("Lo detuvo el usuario".into()));
        // Primero el turno de los locales: así uno que espera no le ocupa el lugar a otro proveedor.
        let _local = match provider {
            ProviderId::Ollama => match flow.local.acquire().await { Ok(p) => Some(p), Err(_) => return stopped() },
            _ => None,
        };
        let Ok(_turn) = flow.all.acquire().await else { return stopped() };
        // El usuario pudo cambiar los permisos mientras esperaba.
        parent.mode = self.parent.lock().unwrap().mode;

        let id = format!("agent-{}", self.next());
        let (control, mut orders) = unbounded_channel();
        self.runs.lock().unwrap().insert(id.clone(), control);
        flow.kids.lock().unwrap().push(id.clone());
        let _ = flow.steps.send((n, "…".into()));
        let mut view = View { host: &self, id: id.clone(), title: String::new(), task: String::new(), steps: vec![], quiet: Some((n, flow.steps.clone())) };
        let schema = Some(&opts["schema"]).filter(|s| s.is_object());
        let result = self.work(&parent, &agent, &prompt, schema, &id, &mut view, &mut orders).await;
        self.runs.lock().unwrap().remove(&id);
        (n, match result {
            Ok(v) => End::Done(v),
            Err(e) => End::Failed(format!("{e:#}")),
        })
    }
}

/// Los modelos que va a usar, además del de la conversación, como se los muestra el permiso.
fn models(home: &Path, parent: &Parent, script: &Script, code: &str, args: Option<&Value>) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut add = |m: Model, text: &str| {
        if let Model::Named(p, name) = adapt(m, text, parent.provider) {
            found.insert(format!("{}/{name}", prefix(p)));
        }
    };
    script.names("model").iter().for_each(|m| add(agents::model(m), m));
    for name in script.names("agentType") {
        if let Some(a) = agents::find(home, &parent.project, &name) {
            // Los del usuario conservan el modelo que les puso.
            let text = if name.contains(':') { a.model_text.clone() } else { "/".into() };
            add(a.model, &text);
        }
    }
    // Un modelo que llega por una variable.
    let re = regex::Regex::new(r#"['"`]((?:claude|openai|gemini|ollama)/[\w.:/-]+)['"`]"#).unwrap();
    let given = args.map(Value::to_string).unwrap_or_default();
    for c in re.captures_iter(code).chain(re.captures_iter(&given)) {
        add(agents::model(&c[1]), &c[1]);
    }
    found.into_iter().collect()
}

/// Lo que se le muestra al usuario antes de empezar. El panel traduce cada línea.
fn summary(meta: &Meta, parent: &Parent, models: &[String], max: usize) -> String {
    let own = format!("{}/{}", prefix(parent.provider), parent.model);
    let others: Vec<&String> = models.iter().filter(|m| **m != own).collect();
    let mut lines = vec![meta.description.clone(), String::new()];
    if !meta.phases.is_empty() {
        lines.push(format!("Fases: {}", meta.phases.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(" → ")));
    }
    let local = parent.provider == ProviderId::Ollama && others.iter().all(|m| m.starts_with("ollama/"));
    lines.push(if local { format!("Agentes: hasta {max}, de a uno") } else { format!("Agentes: hasta {max}, {} a la vez", workflow::AT_ONCE) });
    lines.push(format!("Modelos: {}", [&own].into_iter().chain(others.iter().copied()).cloned().collect::<Vec<_>>().join(", ")));
    let away: Vec<&str> = others.iter().filter(|m| !m.starts_with("ollama/")).map(|m| m.as_str()).collect();
    if parent.provider == ProviderId::Ollama && !away.is_empty() {
        lines.push(format!("Parte del texto va a salir de tu computadora: usa {}", away.join(", ")));
    }
    lines.join("\n")
}

struct Row {
    label: String,
    phase: String,
    model: String,
    /// Lo último que hizo, si está trabajando.
    step: Option<String>,
    done: bool,
    error: Option<String>,
}

impl Row {
    fn json(&self) -> Value {
        let mut v = json!({"label": self.label, "phase": self.phase});
        if !self.model.is_empty() { v["model"] = json!(self.model) }
        if let Some(e) = &self.error { v["error"] = json!(e) }
        v
    }
}

/// El avance, como lo ve el usuario.
struct Board {
    name: String,
    description: String,
    phases: Vec<String>,
    rows: BTreeMap<u32, Row>,
    notes: Vec<String>,
    /// Los que pidió después de llegar al límite.
    over: usize,
    closed: bool,
}

impl Board {
    fn new(meta: &Meta) -> Self {
        Board { name: meta.name.clone(), description: meta.description.clone(), phases: meta.phases.iter().map(|p| p.0.clone()).collect(), rows: BTreeMap::new(), notes: vec![], over: 0, closed: false }
    }

    fn add(&mut self, id: u32, prompt: &str, opts: &Value) {
        let phase = opts["phase"].as_str().unwrap_or_default().to_string();
        self.enter(&phase);
        let short = || prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().chars().take(50).collect();
        let label = opts["label"].as_str().filter(|l| !l.trim().is_empty()).map_or_else(short, Into::into);
        self.rows.insert(id, Row { label, phase, model: opts["model"].as_str().unwrap_or_default().into(), step: None, done: false, error: None });
    }

    fn enter(&mut self, phase: &str) {
        if !phase.is_empty() && !self.phases.iter().any(|p| p == phase) {
            self.phases.push(phase.into());
        }
    }

    fn hear(&mut self, ask: Ask) {
        match ask {
            Ask::Phase(p) => self.enter(&p),
            Ask::Log(t) => self.notes.push(t),
            Ask::Over => self.over += 1,
            Ask::Agent { .. } => {}
        }
    }

    fn label(&self, id: u32) -> String {
        self.rows.get(&id).map(|r| r.label.clone()).unwrap_or_default()
    }

    fn step(&mut self, id: u32, step: String) {
        if let Some(r) = self.rows.get_mut(&id).filter(|r| !r.done) { r.step = Some(step) }
    }

    fn end(&mut self, id: u32, error: Option<String>) {
        let Some(r) = self.rows.get_mut(&id) else { return };
        (r.done, r.step) = (true, None);
        if let Some(e) = &error { self.notes.push(format!("{}: {e}", r.label)) }
        r.error = error;
    }

    fn close(&mut self, error: Option<String>) {
        self.closed = true;
        self.rows.values_mut().for_each(|r| r.step = None);
        self.notes.extend(error);
    }

    fn failed(&self) -> usize {
        self.rows.values().filter(|r| r.error.is_some()).count()
    }

    fn done(&self) -> usize {
        self.rows.values().filter(|r| r.done).count()
    }

    fn title(&self) -> String {
        match self.rows.len() {
            0 => format!("Workflow «{}»", self.name),
            n => format!("Workflow «{}» · {} de {n}", self.name, self.done()),
        }
    }

    fn recent(&self, n: usize) -> String {
        self.notes[self.notes.len().saturating_sub(n)..].iter().map(|t| format!("> {t}")).collect::<Vec<_>>().join("\n")
    }

    /// Casi sin palabras, para que se lea igual en cualquier idioma.
    fn text(&self) -> String {
        let mut out = vec![self.description.clone(), String::new()];
        let loose = self.rows.values().any(|r| r.phase.is_empty()).then(String::new);
        for phase in self.phases.iter().chain(&loose) {
            let rows: Vec<&Row> = self.rows.values().filter(|r| r.phase == *phase).collect();
            let done = rows.iter().filter(|r| r.done).count();
            let failed = rows.iter().filter(|r| r.error.is_some()).count();
            let mark = match () {
                _ if rows.is_empty() => "○",
                _ if done == rows.len() => "✓",
                _ if self.closed => "✗",
                _ => "▸",
            };
            let count = if rows.is_empty() { String::new() } else { format!("{done}/{}", rows.len()) };
            let bad = if failed > 0 { format!("✗ {failed}") } else { String::new() };
            out.push([mark, phase, &count, &bad].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("  "));
            out.extend(rows.iter().filter_map(|r| Some(format!("      {}  {}", r.label, r.step.as_deref()?))));
        }
        if !self.notes.is_empty() {
            out.extend([String::new(), self.recent(NOTES)]);
        }
        out.join("\n")
    }

    fn count(&self) -> String {
        let mut text = format!("Workflow «{}»: {} agentes, {} terminados", self.name, self.rows.len(), self.done() - self.failed());
        if self.failed() > 0 { text.push_str(&format!(", {} fallaron", self.failed())) }
        if self.over > 0 { text.push_str(&format!(", {} no se lanzaron porque se llegó al límite. Decíselo al usuario: el trabajo no está completo", self.over)) }
        text + "."
    }
}

pub(super) fn tool(home: &Path, parent: &Parent) -> Value {
    let claude = parent.provider == ProviderId::Claude;
    let first = if claude {
        "Como tu herramienta Workflow, pero cada agente puede usar un modelo de cualquier proveedor. Usala solo cuando el usuario quiera combinar proveedores en un workflow; si no, usá la tuya."
    } else {
        "Reparte un trabajo grande entre varios agentes con un guion de JavaScript. Usala solo si el usuario pide un workflow o varios agentes, o si la necesita la skill que estás siguiendo; para lo demás trabajá vos."
    };
    let saved = workflow::list(home, &parent.project).iter().map(|m| format!("\n- {}: {}", m.name, m.description)).collect::<String>();
    let saved = if saved.is_empty() { saved } else { format!("\n\nGuardados, para usar con `name`:{saved}") };
    json!({
        "name": if claude { CLAUDE_TOOL } else { TOOL },
        "description": format!("{first} El usuario lo autoriza antes de empezar. Puede tardar mucho: la respuesta es el resultado final y no hay otro aviso.{}{saved}", include_str!("flow.txt")),
        "inputSchema": {
            "type": "object",
            "properties": {
                "script": {"type": "string", "description": "El guion completo."},
                "name": {"type": "string", "description": "Un workflow ya hecho, en vez de `script`. Los de un complemento: `complemento:nombre`."},
                "scriptPath": {"type": "string", "description": "Un archivo con el guion, en vez de `script`."},
                "args": {"description": "Lo que el guion recibe como `args`: un objeto o una lista."},
                "maxAgents": {"type": "integer", "description": format!("Límite de agentes. Sin esto: {} con `script`, {} con `name`.", workflow::WRITTEN, workflow::SAVED)},
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Factory;
    use kravn_protocol::{Decision, Mode};
    use tokio::sync::mpsc::UnboundedReceiver;

    /// Un `claude` que contesta según el pedido y anota cuántos trabajan a la vez.
    const FAKE: &str = r#"
import json, os, re, sys, time
home = os.path.dirname(os.path.abspath(sys.argv[0]))
os.makedirs(home + "/log", exist_ok=True)
def note(t):
    # Uno por archivo: varios programas a la vez en el mismo archivo se pisan en Windows.
    with open(home + f"/log/{time.perf_counter_ns():020}-{os.getpid()}", "w") as f: f.write(t)
def out(o): print(json.dumps(o), flush=True)
def sample(s, key=""):
    if "enum" in s: return s["enum"][0]
    if "const" in s: return s["const"]
    for k in ("anyOf", "oneOf"):
        if k in s: return sample(s[k][0])
    t = s.get("type", "object")
    t = t[0] if isinstance(t, list) else t
    if t == "object": return {k: sample(v, k) for k, v in s.get("properties", {}).items()}
    if t == "array": return [sample(s["items"], key)] * s.get("minItems", 1)
    if "pattern" in s: return next((x for x in ("CWE-78", "C1", "d0/a0.py:1 x") if re.search(s["pattern"], x)), "x")
    return {"integer": s.get("minimum", 1), "number": 1, "boolean": True, "null": None}.get(t, "d0/a0.py" if re.search("file|path|dir|where", key.lower()) else "El texto del usuario llega sin revisar a una orden del sistema (" + key + ")")
model = sys.argv[sys.argv.index("--model") + 1] if "--model" in sys.argv else "-"
for line in sys.stdin:
    d = json.loads(line)
    if d.get("type") == "control_response": out({"type": "result", "session_id": "s", "is_error": False}); continue
    if d.get("type") != "user": continue
    text = d["message"]["content"][0]["text"]
    word = text.split()[0]
    note(f"+ {model} {word}")
    if word == "permiso":
        out({"type": "control_request", "request_id": "r1", "session_id": "s", "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": {"file_path": "a.txt", "content": "x"}}}); continue
    time.sleep(30 if word == "eterno" else 0.2)
    answer = "eco " + word
    schema = re.search(r"este esquema:\n(.*)\n", text)
    if schema and word not in ("terco", "torpe"): answer = "Listo: ```json\n" + json.dumps(sample(json.loads(schema[1]))) + "\n```"
    if "no cumple el formato" in text and "falta `ok`" not in text: answer = "sigo sin JSON" if os.path.exists(home + "/terco") else '{"ok": true}'
    bad = word == "falla"
    if not bad: out({"type": "stream_event", "session_id": "s", "parent_tool_use_id": None, "event": {"delta": {"type": "text_delta", "text": answer}}})
    note(f"- {model} {word}")
    out({"type": "result", "session_id": "s", "is_error": bad, "result": "se rompió" if bad else ""})
"#;

    struct Place {
        home: tempfile::TempDir,
        host: Arc<Host>,
        seen: UnboundedReceiver<Event>,
    }

    fn place(mode: Mode) -> Place {
        let home = tempfile::tempdir().unwrap();
        crate::support::program(home.path(), "claude", FAKE);
        let cwd = home.path().join("p");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>();
        let env = crate::detect::Env { home: home.path().into(), path: [home.path().to_path_buf()].into_iter().chain(path).collect(), ollama_url: "http://127.0.0.1:1".into() };
        let parent = Parent { provider: ProviderId::Claude, model: "opus".into(), mode, cwd: cwd.clone(), project: cwd, agents: vec![] };
        let (events, seen) = unbounded_channel();
        let host = Host::start(Factory::new(env, "/no/existe".into(), home.path().into()), "c".into(), events, Arc::default(), parent, Arc::default(), unbounded_channel().0).unwrap();
        Place { home, host, seen }
    }

    fn script(body: &str) -> Value {
        json!({"script": format!("export const meta = {{ name: 'x', description: 'Prueba', phases: [{{ title: 'Uno' }}] }}\n{body}")})
    }

    impl Place {
        async fn run(&self, body: &str) -> Result<String> {
            tokio::time::timeout(Duration::from_secs(40), self.host.workflow(&script(body), |_| ())).await.unwrap()
        }

        fn log(&self) -> String {
            let mut all: Vec<_> = std::fs::read_dir(self.home.path().join("log")).into_iter().flatten().flatten().map(|e| e.path()).collect();
            all.sort();
            all.iter().map(|p| std::fs::read_to_string(p).unwrap() + "\n").collect()
        }

        async fn until<T>(&mut self, f: impl Fn(Event) -> Option<T>) -> T {
            loop {
                let e = tokio::time::timeout(Duration::from_secs(20), self.seen.recv()).await.unwrap().unwrap();
                if let Some(t) = f(e) { return t }
            }
        }
    }

    fn output(answer: &str) -> Value {
        let path = answer.rsplit("`result`: ").next().unwrap();
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn agents_answer_and_the_result_stays_in_a_file() {
        let mut p = place(Mode::Bypass);
        let schema = "{type: 'object', properties: {ok: {type: 'boolean'}}, required: ['ok']}";
        let body = format!("phase('Uno'); log('empieza'); return await parallel([() => agent('hola'), () => agent('dato', {{schema: {schema}}}), () => agent('torpe', {{schema: {schema}}}), () => agent('falla', {{label: 'malo'}}), () => agent('hola', {{model: 'haiku'}})])");
        let answer = p.run(&body).await.unwrap();
        let file = output(&answer);
        assert_eq!(file["result"], json!(["eco hola", {"ok": true}, {"ok": true}, null, "eco hola"]), "{answer}");
        assert!(file["workflowProgress"][3]["label"] == "malo" && file["workflowProgress"][3]["error"].as_str().unwrap().contains("se rompió"), "{file}");
        assert!(answer.contains("5 agentes, 4 terminados, 1 fallaron"), "{answer}");
        assert!(p.log().contains("+ haiku hola") && p.log().contains("+ opus hola"), "{}", p.log());
        let last = p.until(|e| match e { Event::Tool { title, detail, done: true, ok, .. } => Some((title, detail, ok)), _ => None }).await;
        assert_eq!((last.0.as_str(), last.2), ("Workflow «x» · 5 de 5", true));
        assert!(last.1.contains("✓  Uno  5/5  ✗ 1") && last.1.contains("> empieza"), "{}", last.1);
        assert!(p.host.runs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_stubborn_agent_counts_as_failed_after_three_tries() {
        let p = place(Mode::Bypass);
        std::fs::write(p.home.path().join("terco"), "").unwrap();
        let answer = p.run("return await agent('terco', {schema: {type: 'object', required: ['ok']}})").await.unwrap();
        assert_eq!(output(&answer)["result"], Value::Null);
        assert_eq!(p.log().matches('+').count(), 3);
        assert!(answer.contains("No respondió con el formato pedido"), "{answer}");
    }

    #[tokio::test]
    async fn no_more_than_the_limits() {
        let p = place(Mode::Bypass);
        let mut input = script("return (await parallel(Array.from({length: 9}, (_, i) => () => agent('n' + i)))).filter(Boolean).length");
        input["maxAgents"] = json!(6);
        let answer = p.host.workflow(&input, |_| ()).await.unwrap();
        assert_eq!(output(&answer)["result"], 6);
        assert!(answer.contains("3 no se lanzaron"), "{answer}");
        let (mut now, mut most) = (0, 0);
        for l in p.log().lines() {
            now += if l.starts_with('+') { 1 } else { -1 };
            most = most.max(now);
        }
        assert_eq!(most, workflow::AT_ONCE as i32);
    }

    #[tokio::test]
    async fn it_asks_once_before_starting_and_no_means_nothing_runs() {
        let mut p = place(Mode::Ask);
        for allow in [false, true] {
            let host = p.host.clone();
            let work = tokio::spawn(async move { host.workflow(&script("return await agent('hola', {model: 'openai/terra-no'}) ?? 'nada'"), |_| ()).await });
            let (id, detail) = p.until(|e| match e { Event::Permission { id, detail, .. } => Some((id, detail)), _ => None }).await;
            assert_eq!(detail, "Prueba\n\nFases: Uno\nAgentes: hasta 50, 4 a la vez\nModelos: claude/opus, openai/terra-no");
            assert!(p.host.decide(&id, if allow { Decision::Allow } else { Decision::Deny }));
            let r = work.await.unwrap();
            if allow { assert_eq!(output(&r.unwrap())["result"], "nada") } else { assert!(r.unwrap_err().to_string().contains("no autorizó")) }
        }
        assert_eq!(p.log(), "");
    }

    #[tokio::test]
    async fn a_provider_the_user_did_not_see_is_refused() {
        let mut p = place(Mode::Ask);
        let host = p.host.clone();
        let work = tokio::spawn(async move { host.workflow(&script("return await parallel([() => agent('hola', {model: 'open' + 'ai/terra'})])"), |_| ()).await });
        let id = p.until(|e| match e { Event::Permission { id, .. } => Some(id), _ => None }).await;
        p.host.decide(&id, Decision::Allow);
        assert!(work.await.unwrap().unwrap_err().to_string().contains("no estaba en el permiso"));
    }

    #[tokio::test]
    async fn stopping_ends_every_agent_and_permissions_reach_the_user() {
        let mut p = place(Mode::Ask);
        let host = p.host.clone();
        let work = tokio::spawn(async move { host.workflow(&script("return await parallel([1, 2, 3, 4, 5, 6].map(n => () => agent(n === 1 ? 'permiso' : 'eterno', {label: 'n' + n})))"), |_| ()).await });
        let id = p.until(|e| match e { Event::Permission { id, .. } => Some(id), _ => None }).await;
        p.host.decide(&id, Decision::Allow);
        let (id, title) = p.until(|e| match e { Event::Permission { id, title, .. } => Some((id, title)), _ => None }).await;
        assert!(id.starts_with("agent-") && title.starts_with("n1: "), "{id} {title}");
        let card = p.until(|e| match e { Event::Tool { id, .. } if id.starts_with("workflow-") => Some(id), _ => None }).await;
        assert!(p.host.decide(&card, Decision::Deny));
        let e = tokio::time::timeout(Duration::from_secs(8), work).await.unwrap().unwrap().unwrap_err().to_string();
        assert!(e.contains("Lo detuvo el usuario"), "{e}");
        assert!(p.host.runs.lock().unwrap().is_empty());
        assert!(p.log().matches('+').count() <= workflow::AT_ONCE);
    }

    #[test]
    fn in_another_conversation_a_bare_claude_name_means_its_own_model() {
        let home = tempfile::tempdir().unwrap();
        let plugin = home.path().join(".claude/plugins/synced/c/seg");
        for (path, text) in [(".claude-plugin/plugin.json", r#"{"name":"seg"}"#), ("agents/lector.md", "---\nname: lector\ndescription: d\nmodel: sonnet\ntools: Read, Agent(seg:otro)\n---\nLeé ${CLAUDE_PLUGIN_ROOT}/x")] {
            std::fs::create_dir_all(plugin.join(path).parent().unwrap()).unwrap();
            std::fs::write(plugin.join(path), text).unwrap();
        }
        let parent = |provider| Parent { provider, model: "qwen3:8b".into(), mode: Mode::Ask, cwd: home.path().into(), project: home.path().into(), agents: vec![] };
        let (local, claude) = (parent(ProviderId::Ollama), parent(ProviderId::Claude));
        let get = |p: &Parent, o: Value| agent_for(home.path(), p, &o, "l").unwrap();
        let theirs = get(&local, json!({"agentType": "seg:lector", "effort": "low"}));
        // Con el separador de cada sistema.
        let plugin_file = format!("Leé {}/x", home.path().join(".claude/plugins").join("synced").join("c").join("seg").display());
        assert_eq!((theirs.model.clone(), theirs.prompt.as_str(), theirs.read_only()), (Model::Inherit, plugin_file.as_str(), true));
        let sonnet = Model::Named(ProviderId::Claude, "sonnet".into());
        assert_eq!(get(&claude, json!({"agentType": "seg:lector"})).model, sonnet);
        assert_eq!(get(&local, json!({"model": "opus"})).model, Model::Inherit);
        assert_eq!(get(&local, json!({"model": "claude/sonnet"})).model, sonnet);
        assert!(agent_for(home.path(), &local, &json!({"agentType": "seg:nadie"}), "l").is_err());

        let s = |body: &str| Script::parse(&format!("export const meta = {{ name: 'x', description: 'd' }}\n{body}")).unwrap();
        let named = |p: &Parent, body: &str| models(home.path(), p, &s(body), body, Some(&json!({"m": "openai/sol"})));
        assert_eq!(named(&local, "await agent('a', {agentType: 'seg:lector', model: 'sonnet'})"), ["openai/sol"]);
        assert_eq!(named(&claude, "await agent('a', {agentType: 'seg:lector'})"), ["claude/sonnet", "openai/sol"]);
        let text = summary(&s("").meta, &local, &["claude/sonnet".into()], 50);
        assert!(text.contains("va a salir de tu computadora: usa claude/sonnet") && text.contains("Modelos: ollama/qwen3:8b, claude/sonnet"), "{text}");
        assert!(summary(&s("").meta, &local, &[], 50).contains("de a uno"));
        assert_eq!(tool(home.path(), &local)["name"], "Workflow");
        assert_eq!(tool(home.path(), &claude)["name"], "run_workflow");
    }

    /// El guion real del escaneo de seguridad, con agentes simulados. No viene con Kravn:
    /// `SCAN_PLUGIN=<carpeta del complemento> cargo test real_scan -- --ignored`
    #[tokio::test]
    #[ignore]
    #[cfg(unix)]
    async fn real_scan() {
        let plugin = std::path::PathBuf::from(std::env::var("SCAN_PLUGIN").unwrap());
        let p = place(Mode::Bypass);
        let plugins = p.home.path().join(".claude/plugins/synced/c");
        std::fs::create_dir_all(&plugins).unwrap();
        std::os::unix::fs::symlink(std::fs::canonicalize(plugin).unwrap(), plugins.join("seg")).unwrap();
        let (root, dir) = (p.home.path().join("p"), p.home.path().join("CLAUDE-SECURITY-20260101-000000/.claude-security-run"));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..12 {
            std::fs::create_dir_all(root.join(format!("d{}", i % 3))).unwrap();
            std::fs::write(root.join(format!("d{}/a{i}.py", i % 3)), "import os\nos.system(input())\n").unwrap();
        }
        let sh = |cmd: &str, args: &[&str]| {
            let o = std::process::Command::new(cmd).args(args).current_dir(&root).output().unwrap();
            format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
        };
        sh("git", &["init", "-q"]);
        sh("git", &["add", "."]);
        sh("git", &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "-qm", "x"]);
        let script = |n: &str| plugins.join("seg/scripts").join(n).display().to_string();
        let (r, d) = (root.canonicalize().unwrap().display().to_string(), dir.canonicalize().unwrap().display().to_string());
        let effort = std::env::var("SCAN_EFFORT").unwrap_or("medium".into());
        let said = sh("python3", &[&script("write_scan_meta.py"), &d, &r, "--mode", "scan", "--effort", &effort]);
        println!("{said}");
        let get = |k: &str| said.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(": ")).and_then(|v| serde_json::from_str::<Value>(v).ok()).unwrap_or_default();
        let args = json!({"scanRoot": r, "runDir": d, "mode": "scan", "effort": effort, "scope": null, "range": null, "fileCount": get("file_count"), "topLevelDirs": get("top_level_dirs"), "dirFileCounts": get("dir_file_counts"),
            "listedCommits": get("listed_commits"), "lastReport": get("last_report"), "packCount": get("pack_count"), "gitFromCwd": get("git_from_cwd"), "focus": null});
        let input = json!({"name": "claude-security:scan", "args": args.to_string()});
        let answer = tokio::time::timeout(Duration::from_secs(300), p.host.workflow(&input, |_| ())).await.expect("los reintentos del guion esperan minutos: algún agente falla").unwrap();
        println!("{answer}");
        let path = answer.rsplit("`result`: ").next().unwrap();
        println!("{}", sh("python3", &[&script("save_result.py"), path, &d]));
    }
}
