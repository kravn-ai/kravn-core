//! Corre los agentes que pide un modelo, con el modelo de cada agente.
//!
//! Los programas reciben un servidor MCP con la herramienta `run_agent`. Ese servidor es este mismo binario
//! haciendo de puente (`bridge`) hacia un socket privado: el agente corre acá, así sus permisos y sus pasos
//! llegan al panel de la conversación.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use kravn_protocol::{Decision, Event, Mode, ProviderId, Question, Request, Task, TaskStatus};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::oneshot;

use crate::agents::{self, Agent, Model};
use crate::hub::{reader, Factory};
use crate::memory::Record;
use crate::os::{Listener, Stream};
use crate::peers::{self, Message, Peer};
use crate::providers::{Events, Turn};
use crate::{context, detect, memory, schema};

mod flow;

pub const SERVER: &str = "kravn_agents";
pub const TOOL: &str = "run_agent";
/// Con los nombres de Claude Code, que es como los nombran las reglas y las skills.
const ASK: &str = "AskUserQuestion";
const TASKS: &str = "TodoWrite";
/// Los archivos que el usuario le sumó a un proyecto de Chat, donde no hay terminal.
const FILES: &str = "ReadProjectFile";
/// Letras por lectura.
const PAGE: usize = 40_000;
/// Veces que se le pide a un agente que corrija el formato de su respuesta.
const FIXES: u8 = 2;
/// Lo que pregunta la extensión del navegador antes de entrar a un sitio.
const QUESTION: &str = "kravn/question";
/// Un comando que se va a escribir en una terminal del usuario.
const COMMAND: &str = "kravn/command";
const SITE: &str = "site-";

type Answers = Option<Vec<Vec<String>>>;

pub enum Inbox {
    Message(Message),
    Order(Request),
}

/// Lo que un agente toma de la conversación que lo llamó.
#[derive(Clone)]
pub struct Parent {
    pub provider: ProviderId,
    pub model: String,
    pub mode: Mode,
    pub cwd: PathBuf,
    /// Donde están las reglas y la memoria. Es distinta de `cwd` si trabaja en una copia separada.
    pub project: PathBuf,
    pub agents: Vec<Agent>,
}

pub struct Host {
    factory: Factory,
    chat: String,
    events: Events,
    record: Arc<Mutex<Option<Record>>>,
    parent: Mutex<Parent>,
    /// Agentes en curso, por el prefijo de sus permisos.
    runs: Mutex<HashMap<String, UnboundedSender<Request>>>,
    /// Empieza en la hora actual: al retomar una conversación, no repite los números ya usados.
    count: Mutex<u64>,
    peer: Arc<Peer>,
    /// Preguntas sin contestar.
    asked: Mutex<HashMap<String, oneshot::Sender<Answers>>>,
    /// Confirmaciones que pide una regla del usuario.
    /// `true` si «Sin permisos» la contesta sola; una regla del usuario se pregunta siempre.
    confirms: Mutex<HashMap<String, (oneshot::Sender<bool>, bool)>>,
    /// Lo que se acaba de confirmar, para que el programa no lo vuelva a preguntar.
    confirmed: Mutex<Vec<String>>,
    /// Lo que escriben las otras conversaciones, para quien maneja esta.
    inbox: UnboundedSender<Inbox>,
    /// La carpeta solo la puede abrir el usuario y se borra al cerrar.
    dir: tempfile::TempDir,
}

impl Host {
    pub(crate) fn start(factory: Factory, chat: String, events: Events, record: Arc<Mutex<Option<Record>>>, parent: Parent, peer: Arc<Peer>, inbox: UnboundedSender<Inbox>) -> Result<Arc<Self>> {
        let dir = tempfile::Builder::new().prefix("kravn-").tempdir()?;
        let listener = Listener::bind(&dir.path().join("s"))?;
        let host = Arc::new(Host { factory, chat, events, record, parent: Mutex::new(parent), runs: Default::default(), count: Mutex::new(peers::now()), peer, asked: Default::default(), confirms: Default::default(), confirmed: Default::default(), inbox, dir });
        let weak = Arc::downgrade(&host);
        tokio::spawn(async move {
            while let Ok(stream) = listener.accept().await {
                let Some(host) = weak.upgrade() else { break };
                tokio::spawn(serve(host, stream));
            }
        });
        Ok(host)
    }

    pub fn socket(&self) -> PathBuf {
        self.dir.path().join("s")
    }

    pub fn update(&self, parent: Parent) {
        *self.parent.lock().unwrap() = parent;
    }

    pub fn guard(&self) -> crate::guard::Guard {
        crate::guard::Guard { socket: self.socket(), project: self.parent.lock().unwrap().project.clone() }
    }

    async fn confirm(&self, title: &str, detail: &str) -> bool {
        let yes = self.wait(title, detail, false).await;
        if yes {
            self.confirmed.lock().unwrap().push(detail.into());
        }
        yes
    }

    /// Muestra un permiso y espera, salvo en «Sin permisos».
    async fn allow(&self, title: &str, detail: &str) -> bool {
        self.wait(title, detail, true).await
    }

    async fn wait(&self, title: &str, detail: &str, skips: bool) -> bool {
        let (tx, rx) = oneshot::channel();
        let id = format!("rule-{}", self.next());
        {
            // Con la lista tomada, para que un cambio de modo no quede entre la consulta y el aviso.
            let mut all = self.confirms.lock().unwrap();
            if skips && self.free() {
                return true;
            }
            all.insert(id.clone(), (tx, skips));
        }
        let _ = self.events.send(Event::Permission { chat: self.chat.clone(), id, title: title.into(), detail: detail.into(), files: vec![] });
        rx.await.unwrap_or(false)
    }

    /// `false` si el permiso no es de un agente ni de una regla.
    pub fn decide(&self, permission: &str, decision: Decision) -> bool {
        if permission.starts_with("rule-") {
            if let Some((tx, _)) = self.confirms.lock().unwrap().remove(permission) {
                let _ = tx.send(decision == Decision::Allow);
            }
            return true;
        }
        // El botón de detener de un workflow, sin cortar la respuesta entera.
        if permission.starts_with("workflow-") {
            if let Some(tx) = self.runs.lock().unwrap().get(permission) {
                let _ = tx.send(Request::Stop { chat: self.chat.clone() });
            }
            return true;
        }
        let Some((run, id)) = permission.split_once(':').filter(|(r, _)| r.starts_with("agent-")) else { return false };
        if let Some(tx) = self.runs.lock().unwrap().get(run) {
            let _ = tx.send(Request::Decide { chat: self.chat.clone(), permission: id.into(), decision });
        }
        true
    }

    /// Cambia los permisos de los agentes en curso. Devuelve las preguntas que ya no hacen falta.
    pub fn set_mode(&self, mode: Mode) -> Vec<String> {
        self.parent.lock().unwrap().mode = mode;
        for tx in self.runs.lock().unwrap().values() {
            let _ = tx.send(Request::Mode { chat: self.chat.clone(), mode });
        }
        let mut asked = self.asked.lock().unwrap();
        let mut settled: Vec<String> = asked.keys().filter(|id| mode == Mode::Bypass && id.starts_with(SITE)).cloned().collect();
        settled.iter().for_each(|id| drop(asked.remove(id)));
        let mut confirms = self.confirms.lock().unwrap();
        let free: Vec<String> = confirms.iter().filter(|(_, (_, skips))| mode == Mode::Bypass && *skips).map(|(id, _)| id.clone()).collect();
        for id in free {
            if let Some((tx, _)) = confirms.remove(&id) {
                let _ = tx.send(true);
            }
            settled.push(id);
        }
        settled
    }

    /// Las mismas reglas que un comando del modelo. `Err` dice por qué no.
    async fn terminal(&self, command: &str) -> Result<()> {
        let (mode, project, cwd) = { let p = self.parent.lock().unwrap(); (p.mode, p.project.clone(), p.cwd.clone()) };
        if mode == Mode::Plan {
            bail!("Está planificando: todavía no se corre nada.");
        }
        // Un chat prohíbe los comandos porque no hay proyecto; acá valen solo las reglas del usuario.
        let project = if crate::guard::sealed(&project) { self.dir.path().to_path_buf() } else { project };
        let allowed = crate::guard::terminal(command, &cwd, &self.factory.env.home, &project, &self.socket()).await?;
        if allowed || self.allow("Ejecutar en la terminal", command).await {
            return Ok(());
        }
        bail!("El usuario no lo permitió. No lo intentes por otro camino: preguntale cómo seguir.")
    }

    /// `true` si el usuario eligió trabajar sin permisos.
    fn free(&self) -> bool {
        self.parent.lock().unwrap().mode == Mode::Bypass
    }

    /// `Err` si la pregunta no es de esta herramienta.
    pub fn answer(&self, id: &str, answers: Answers) -> std::result::Result<(), Answers> {
        match self.asked.lock().unwrap().remove(id) {
            Some(tx) => {
                let _ = tx.send(answers);
                Ok(())
            }
            None => Err(answers),
        }
    }

    /// Muestra una tarjeta en la conversación y espera. `None` si el usuario no contestó.
    async fn question(&self, kind: &str, questions: Vec<Question>) -> Answers {
        let (tx, rx) = oneshot::channel();
        let id = format!("{kind}{}", self.next());
        self.asked.lock().unwrap().insert(id.clone(), tx);
        let _ = self.events.send(Event::Question { chat: self.chat.clone(), id, questions });
        rx.await.ok().flatten()
    }

    async fn ask(&self, input: &Value) -> Result<String> {
        let questions = crate::providers::claude::questions(input);
        if questions.is_empty() || questions.iter().any(|q| q.text.trim().is_empty()) {
            bail!("Falta `questions`, con `question` y `options`");
        }
        Ok(match self.question("ask-", questions.clone()).await {
            Some(answers) => questions.iter().zip(answers).map(|(q, a)| format!("{}\nRespuesta del usuario: {}", q.text, a.join(", "))).collect::<Vec<_>>().join("\n\n"),
            None => "El usuario prefirió no contestar. Seguí con lo que te parezca mejor y decile qué elegiste.".into(),
        })
    }

    fn tasks(&self, input: &Value) -> Result<String> {
        let status = |s: &Value| match s.as_str() {
            Some("completed") => TaskStatus::Completed,
            Some("in_progress") => TaskStatus::InProgress,
            _ => TaskStatus::Pending,
        };
        let all = input["todos"].as_array().context("Falta `todos`")?;
        let tasks = all.iter().filter_map(|t| Some(Task { text: t["content"].as_str()?.into(), status: status(&t["status"]) })).collect();
        let _ = self.events.send(Event::Tasks { chat: self.chat.clone(), tasks });
        Ok("Lista actualizada".into())
    }

    /// El editor se cerró: nadie va a contestar. Los agentes siguen.
    pub fn refuse(&self) {
        self.confirms.lock().unwrap().clear();
        self.asked.lock().unwrap().clear();
    }

    pub fn stop(&self) {
        self.confirms.lock().unwrap().clear();
        self.asked.lock().unwrap().clear();
        for tx in self.runs.lock().unwrap().values() {
            let _ = tx.send(Request::Stop { chat: self.chat.clone() });
        }
    }

    fn next(&self) -> u64 {
        let mut n = self.count.lock().unwrap();
        *n += 1;
        *n
    }

    fn show(&self, title: String, detail: String, ok: bool) {
        let _ = self.events.send(Event::Tool { chat: self.chat.clone(), id: format!("peer-{}", self.next()), title, detail, done: true, ok, about: String::new(), output: String::new() });
    }

    async fn list(&self) -> Result<String> {
        let me = self.peer.card().context("Esta conversación no está abierta")?;
        let all = peers::others(&self.factory.data, &me.root, &me.chat);
        let ours: Vec<String> = all.iter().chain([&me]).filter_map(|c| c.session.clone()).collect();
        let outside = peers::outside(&self.factory.env, &me.root, &ours).await;
        let text = peers::describe(&me, &all, &outside);
        self.show(format!("Otras sesiones: {}", all.len() + outside.len()), text.clone(), true);
        Ok(text)
    }

    async fn message(&self, to: &str, text: &str) -> Result<String> {
        let result = async {
            if text.trim().is_empty() {
                bail!("Falta `message`");
            }
            let me = self.peer.card().context("Esta conversación no está abierta")?;
            let to = peers::find(&peers::others(&self.factory.data, &me.root, &me.chat), to)?;
            let message = Message { short: me.short(), model: me.model_name(), from: me.name, text: text.trim().into(), quiet: false, mode: Some(self.parent.lock().unwrap().mode) };
            let fate = peers::deliver(&to, &message).await?;
            Ok((to.name, fate))
        }
        .await;
        match result {
            Ok((name, fate)) => {
                self.show(format!("Mensaje a «{name}»"), text.trim().into(), true);
                Ok(format!("Entregado a {name}. {fate}"))
            }
            Err(e) => {
                self.show(format!("Mensaje a «{to}»"), format!("{}\n\nNo se entregó: {e:#}", text.trim()), false);
                Err(e)
            }
        }
    }

    /// Un mensaje de otra conversación. Devuelve qué va a pasar con él.
    fn receive(&self, params: &Value) -> Value {
        let Ok(message) = serde_json::from_value::<Message>(params.clone()) else { return json!("") };
        let fate = if self.peer.busy() {
            "Está trabajando: lo lee apenas termine el paso en curso."
        } else if self.peer.wakes.load(std::sync::atomic::Ordering::SeqCst) >= peers::MAX_WAKES {
            "Ya cruzaron muchos mensajes seguidos: lo va a leer cuando su usuario le escriba. No insistas."
        } else {
            "Estaba libre: se pone a trabajar con esto."
        };
        let _ = self.inbox.send(Inbox::Message(message));
        json!(fate)
    }

    async fn run(&self, name: &str, task: &str, started: impl FnOnce(String)) -> Result<String> {
        let parent = self.parent.lock().unwrap().clone();
        let known = || parent.agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
        // Una skill puede llamar a los agentes de su complemento.
        let theirs = || agents::find(&self.factory.env.home, &parent.project, name).filter(|_| name.contains(':')).map(|mut a| {
            a.model = flow::adapt(a.model, &a.model_text, parent.provider);
            a
        });
        let agent = parent.agents.iter().find(|a| a.name == name).cloned().or_else(theirs).with_context(|| format!("No existe el agente `{name}`. Hay: {}", known()))?;
        let id = format!("agent-{}", self.next());
        let (control, mut orders) = unbounded_channel();
        self.runs.lock().unwrap().insert(id.clone(), control);
        started(id.clone());
        let mut view = View { host: self, id: id.clone(), title: format!("Agente {name} · {}", agent.model_text), task: task.into(), steps: vec![], quiet: None };
        view.show(None);
        let result = self.work(&parent, &agent, task, None, &id, &mut view, &mut orders).await.map(|v| v.as_str().unwrap_or_default().to_string());
        self.runs.lock().unwrap().remove(&id);
        view.steps.push(match &result {
            Ok(answer) => format!("\n{answer}"),
            Err(e) => format!("\nError: {e:#}"),
        });
        view.show(Some(result.is_ok()));
        result
    }

    /// `schema`: la respuesta tiene que ser un JSON así, y si no lo es se le pide que la corrija.
    #[allow(clippy::too_many_arguments)]
    async fn work(&self, parent: &Parent, agent: &Agent, task: &str, schema: Option<&Value>, id: &str, view: &mut View<'_>, orders: &mut tokio::sync::mpsc::UnboundedReceiver<Request>) -> Result<Value> {
        let (provider, model) = match &agent.model {
            Model::Inherit => (parent.provider, parent.model.clone()),
            Model::Named(ProviderId::Codex, m) => (ProviderId::Codex, self.openai(m, &parent.cwd).await?),
            Model::Named(ProviderId::Antigravity, m) => (ProviderId::Antigravity, self.gemini(m, &parent.cwd).await?),
            Model::Named(p, m) => (*p, m.clone()),
            Model::Unknown(m) => bail!("Kravn no conoce el modelo `{m}`. Usá claude/…, openai/…, gemini/… u ollama/… en el archivo del agente"),
        };
        if provider == ProviderId::Ollama {
            let pull = detect::ollama_pull(&self.factory.env.ollama_url, &model, |status| {
                view.steps.clear();
                view.steps.push(status);
                view.show(None);
            });
            let downloaded = tokio::select! {
                r = pull => r?,
                _ = stopped(orders) => bail!("Lo detuvo el usuario"),
            };
            if downloaded {
                self.factory.refresh_ollama(&parent.cwd, &self.events);
            }
        }
        let (tx, mut rx) = unbounded_channel();
        let mut program = self.factory.create(provider, &model, tx, Default::default()).await?;
        let reader = reader(&program, provider);
        let (home, cwd, name) = (self.factory.env.home.clone(), parent.project.clone(), model.clone());
        let mut context = tokio::task::spawn_blocking(move || context::build(&home, &cwd, provider, &name, reader)).await?;
        crate::mcp::ask_here(&mut context.mcp, &self.socket());
        context.text.push_str(&format!(
            "\n# Tu papel\n\nSos el agente `{}`. Te llamó otro modelo, que no ve tus pasos: tu último mensaje es lo único que recibe, así que poné ahí el resultado completo. \
             No termines con una pregunta. Si una acción necesita permiso, intentala igual: el usuario lo recibe y lo aprueba.\n\n{}\n",
            agent.name, agent.prompt
        ));
        let mut turn = Turn {
            chat: self.chat.clone(),
            model,
            // "Planificar" es solo lectura en Codex y en el motor local. A Claude se le quitan las herramientas.
            mode: if agent.read_only() && provider != ProviderId::Claude { Mode::Plan } else { parent.mode },
            cwd: parent.cwd.clone(),
            text: schema.map_or_else(|| task.into(), |s| format!(
                "{task}\n\n# Formato de tu respuesta\n\nTu último mensaje tiene que ser solo un JSON válido, sin texto antes ni después, que cumpla este esquema:\n{s}\n\
                 Si las instrucciones nombran la herramienta `StructuredOutput`, no la busques: ese mensaje la reemplaza."
            )),
            effort: effort(agent.effort.as_deref(), provider),
            tools: agent.tools.clone(),
            context,
            guard: Some(self.guard()), ..Turn::default()
        };
        let mut left = FIXES;
        loop {
            program.send(turn.clone()).await?;
            let (mut answer, mut error) = (String::new(), None);
            loop {
                tokio::select! {
                    e = rx.recv() => {
                        let e = e.context("El programa se cerró")?;
                        if let Some(r) = self.record.lock().unwrap().as_mut() {
                            r.files_of(&e);
                        }
                        if let (Event::Tool { title, detail, done: true, ok: true, .. }, Some(me)) = (&e, self.peer.card()) {
                            self.peer.touched(&memory::changed(&me.root, title, detail));
                        }
                        match e {
                            Event::Text { delta, .. } => answer.push_str(&delta),
                            // Un agente suyo avisa cada paso: alcanza con decir una vez que lo abrió.
                            Event::Tool { title, done: false, .. } if title.starts_with("Agente ") && view.steps.contains(&format!("· {title}")) => {}
                            Event::Tool { title, done: false, .. } => {
                                // Lo que dice entre pasos no es el resultado.
                                answer.clear();
                                view.steps.push(format!("· {title}"));
                                view.show(None);
                            }
                            Event::Permission { id: ask, title, detail, files, .. } => {
                                let title = format!("{}: {title}", agent.name);
                                let _ = self.events.send(Event::Permission { chat: self.chat.clone(), id: format!("{id}:{ask}"), title, detail, files });
                            }
                            // Un agente trabaja sin conversar con el usuario.
                            Event::Question { id, .. } => program.answer(&id, None)?,
                            Event::Error { message, .. } => error = Some(message),
                            Event::Done { .. } => break,
                            _ => {}
                        }
                    }
                    order = orders.recv() => match order {
                        Some(Request::Decide { permission, decision, .. }) => program.decide(&permission, decision)?,
                        // Un agente de solo lectura sigue siéndolo.
                        Some(Request::Mode { mode, .. }) => if !agent.read_only() || provider == ProviderId::Claude {
                            let changed = program.set_mode(mode);
                            for ask in changed.settled {
                                let _ = self.events.send(Event::Settled { chat: self.chat.clone(), id: format!("{id}:{ask}") });
                            }
                            if !changed.applied {
                                let _ = self.events.send(crate::providers::late(&self.chat));
                            }
                        },
                        _ => {
                            let _ = program.stop();
                            // Dar tiempo a que el rechazo de los permisos llegue antes de terminar el proceso.
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            bail!("Lo detuvo el usuario");
                        }
                    }
                }
            }
            let wrong = match (answer.trim(), error, schema) {
                ("", Some(e), _) => bail!(e),
                ("", None, None) => bail!("Terminó sin responder"),
                (text, _, None) => return Ok(text.into()),
                (text, _, Some(s)) => match schema::read(text, s) {
                    Ok(v) => return Ok(v),
                    Err(why) => why,
                },
            };
            if left == 0 {
                bail!("No respondió con el formato pedido: {wrong}");
            }
            left -= 1;
            turn.text = format!("Tu último mensaje no cumple el formato pedido:\n{wrong}\n\nNo repitas el trabajo. Respondé de nuevo, completo y corregido, solo con el JSON.");
        }
    }

    /// "pro" → el primer modelo de Antigravity que se llame así.
    async fn gemini(&self, name: &str, cwd: &Path) -> Result<String> {
        let status = detect::antigravity(&self.factory.env, cwd).await;
        if let Some(reason) = status.reason {
            bail!(reason);
        }
        let all: Vec<&str> = status.models.iter().map(|m| m.id.as_str()).collect();
        let found = all.iter().find(|m| **m == name).or_else(|| all.iter().find(|m| m.contains(name)));
        found.map(|m| m.to_string()).with_context(|| format!("Antigravity no tiene `{name}` en tu cuenta. Hay: {}", all.join(", ")))
    }

    /// "terra" → el modelo más nuevo de esa familia que tenga la cuenta.
    async fn openai(&self, name: &str, cwd: &Path) -> Result<String> {
        if name.starts_with("gpt-") {
            return Ok(name.into());
        }
        let status = detect::codex(&self.factory.env, cwd).await;
        if let Some(reason) = status.reason {
            bail!(reason);
        }
        newest(status.models.iter().map(|m| m.id.as_str()), name).with_context(|| {
            format!("OpenAI no tiene `{name}` en tu cuenta. Hay: {}", status.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(", "))
        })
    }
}

/// Los nombres son los de Claude Code. A un modelo local no se le puede pedir.
fn effort(name: Option<&str>, provider: ProviderId) -> Option<String> {
    match (provider, name?) {
        (ProviderId::Ollama, _) => None,
        (ProviderId::Codex | ProviderId::Antigravity, "max") => Some("xhigh".into()),
        (_, e) => Some(e.into()),
    }
}

async fn stopped(orders: &mut tokio::sync::mpsc::UnboundedReceiver<Request>) {
    while let Some(r) = orders.recv().await {
        if matches!(r, Request::Stop { .. }) {
            break;
        }
    }
}

fn newest<'a>(models: impl Iterator<Item = &'a str>, name: &str) -> Option<String> {
    let version = |m: &str| -> Vec<u32> { m.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect() };
    let family = |m: &&str| *m == name || m.strip_suffix(name).is_some_and(|r| r.ends_with('-'));
    models.filter(family).max_by_key(|m| version(m)).map(Into::into)
}

/// Una sola línea en el panel por agente, con sus pasos adentro.
struct View<'a> {
    host: &'a Host,
    id: String,
    title: String,
    task: String,
    steps: Vec<String>,
    /// En un workflow no tiene línea propia: su último paso se ve en la del workflow.
    quiet: Option<(u32, UnboundedSender<(u32, String)>)>,
}

impl View<'_> {
    fn show(&self, finished: Option<bool>) {
        if let Some((n, tx)) = &self.quiet {
            let _ = tx.send((*n, self.steps.last().map(|s| s.trim_start_matches("· ").to_string()).unwrap_or_default()));
            return;
        }
        let detail = format!("{}\n\n{}", self.task, self.steps.join("\n"));
        let (done, ok) = (finished.is_some(), finished.unwrap_or(true));
        let _ = self.host.events.send(Event::Tool { chat: self.host.chat.clone(), id: self.id.clone(), title: self.title.clone(), detail, done, ok, about: String::new(), output: String::new() });
    }
}

/// Protocolo MCP con el programa que llamó.
async fn serve(host: Arc<Host>, stream: Stream) {
    let (read, mut write) = stream.into_split();
    let (tx, mut rx) = unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            if write.write_all(format!("{v}\n").as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let calls: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let stop = |host: &Host, run: &str| {
        if let Some(tx) = host.runs.lock().unwrap().get(run) {
            let _ = tx.send(Request::Stop { chat: host.chat.clone() });
        }
    };
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let p = &v["params"];
        let Some(id) = v.get("id").cloned() else {
            if v["method"] == "notifications/cancelled" {
                if let Some(run) = calls.lock().unwrap().get(&p["requestId"].to_string()) {
                    stop(&host, run);
                }
            }
            continue;
        };
        let result = match v["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": p["protocolVersion"], "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER, "version": env!("CARGO_PKG_VERSION")},
            }),
            Some("tools/list") => {
                let (home, parent) = (host.factory.env.home.clone(), host.parent.lock().unwrap().clone());
                json!({"tools": tokio::task::spawn_blocking(move || tools(&home, &parent)).await.unwrap_or_default()})
            },
            Some(peers::METHOD) => host.receive(p),
            // El panel volvió a abrirse mientras esta conversación seguía en segundo plano.
            Some(peers::ORDER) => {
                if let Ok(r @ (Request::Send { .. } | Request::Stop { .. })) = serde_json::from_value(p.clone()) {
                    let _ = host.inbox.send(Inbox::Order(r));
                }
                json!("")
            }
            Some(crate::guard::CONFIRMED) => {
                let mut all = host.confirmed.lock().unwrap();
                let at = all.iter().position(|d| p["detail"] == *d);
                json!(at.map(|i| all.remove(i)).is_some())
            }
            Some(crate::guard::CONFIRM) => {
                let (host, tx, p) = (host.clone(), tx.clone(), p.clone());
                tokio::spawn(async move {
                    let text = |k: &str| p[k].as_str().unwrap_or_default();
                    // Lo que pregunta Kravn por su cuenta, no una regla del usuario.
                    let own = p["own"] == true;
                    let yes = if own { host.allow(text("title"), text("detail")).await } else { host.confirm(text("title"), text("detail")).await };
                    let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": yes}));
                });
                continue;
            }
            Some(COMMAND) => {
                let (host, tx, command) = (host.clone(), tx.clone(), p["command"].as_str().unwrap_or_default().to_string());
                tokio::spawn(async move {
                    let result = host.terminal(&command).await.map_or_else(|e| json!({"denied": format!("{e:#}")}), |()| json!(true));
                    let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
                });
                continue;
            }
            Some(QUESTION) => {
                let (host, tx, questions) = (host.clone(), tx.clone(), crate::providers::claude::questions(p));
                tokio::spawn(async move {
                    let answers = if host.free() { None } else { host.question(SITE, questions).await };
                    // Sin permisos: entra esta vez, sin que el sitio quede autorizado.
                    let result = if answers.is_none() && host.free() { json!("once") } else { json!(answers) };
                    let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
                });
                continue;
            }
            Some("tools/call") => {
                let (host, tx, calls, p) = (host.clone(), tx.clone(), calls.clone(), p.clone());
                tokio::spawn(async move {
                    let text = |k: &str| p["arguments"][k].as_str().unwrap_or_default().to_string();
                    let key = id.to_string();
                    let (agent, task) = (text("agent"), text("task"));
                    let started = |run| drop(calls.lock().unwrap().insert(key.clone(), run));
                    let work = async {
                        match p["name"].as_str().unwrap_or_default() {
                            TOOL => host.run(&agent, &task, started).await,
                            flow::TOOL | flow::CLAUDE_TOOL => host.workflow(&p["arguments"], started).await,
                            peers::LIST => host.list().await,
                            peers::SEND => host.message(&text("to"), &text("message")).await,
                            ASK => host.ask(&p["arguments"]).await,
                            TASKS => host.tasks(&p["arguments"]),
                            FILES => {
                                let (project, name) = (host.parent.lock().unwrap().project.clone(), text("name"));
                                let from = p["arguments"]["from"].as_u64().unwrap_or(0) as usize;
                                tokio::task::spawn_blocking(move || page(&project, &name, from)).await?
                            }
                            _ => Err(anyhow!("no existe")),
                        }
                    };
                    tokio::pin!(work);
                    // Un agente puede tardar: sin señales, el programa podría darlo por muerto.
                    let mut beat = tokio::time::interval(Duration::from_secs(10));
                    let mut n = 0;
                    let result = loop {
                        tokio::select! {
                            r = &mut work => break r,
                            _ = beat.tick() => if let Some(token) = p["_meta"].get("progressToken") {
                                n += 1;
                                let _ = tx.send(json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": token, "progress": n}}));
                            }
                        }
                    };
                    calls.lock().unwrap().remove(&key);
                    let (text, failed) = match result {
                        Ok(t) => (t, false),
                        Err(e) => (format!("{e:#}"), true),
                    };
                    let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": text}], "isError": failed}}));
                });
                continue;
            }
            Some("ping") => json!({}),
            _ => {
                let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no existe"}}));
                continue;
            }
        };
        let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }
    // El programa se cerró: nadie espera ya a sus agentes.
    for run in calls.lock().unwrap().values() {
        stop(&host, run);
    }
}

fn tools(home: &Path, parent: &Parent) -> Vec<Value> {
    let agents = &parent.agents;
    let mut all = vec![
        json!({
            "name": peers::LIST,
            "description": "Muestra las otras sesiones abiertas en este proyecto, con cualquier modelo: nombre, si está trabajando, su último pedido y los archivos que cambió. Usala antes de escribir si puede haber otra sesión tocando los mismos archivos.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": peers::SEND,
            "description": "Le escribe a otra sesión abierta en este proyecto. Si está trabajando lo lee enseguida; si está libre, se pone a trabajar con tu mensaje. Su respuesta te llega sola como un mensaje nuevo.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {"type": "string", "description": "Nombre de la sesión o su identificador, como los muestra ListAgents."},
                    "message": {"type": "string", "description": "Mensaje completo. La otra sesión no ve esta conversación."},
                },
                "required": ["to", "message"],
            },
        }),
    ];
    all.push(json!({
            "name": TASKS,
            "description": "Lista de tareas del pedido, que el usuario ve mientras trabajás. Usala cuando el pedido tenga tres pasos o más. Mandá siempre la lista completa y actualizala al empezar y al terminar cada paso.",
            "inputSchema": {
                "type": "object",
                "properties": {"todos": {"type": "array", "items": {
                    "type": "object",
                    "properties": {"content": {"type": "string"}, "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}},
                    "required": ["content", "status"],
                }}},
                "required": ["todos"],
            },
        }));
    let files = project_files(&parent.project);
    if !files.is_empty() {
        all.push(json!({
            "name": FILES,
            "description": "Lee un archivo de este proyecto, como texto. Usala cuando el pedido pueda depender de lo que dice.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "enum": files},
                    "from": {"type": "integer", "description": "Desde qué letra seguir, si es largo."},
                },
                "required": ["name"],
            },
            "annotations": {"readOnlyHint": true},
        }));
    }
    // Claude tiene sus propias preguntas.
    if parent.provider != ProviderId::Claude {
        all.push(json!({
            "name": ASK,
            "description": "Le muestra al usuario una pregunta con opciones para elegir y espera su respuesta. Usala solo cuando necesites una decisión suya para seguir. Siempre puede escribir otra respuesta.",
            "inputSchema": {
                "type": "object",
                "properties": {"questions": {"type": "array", "minItems": 1, "maxItems": 4, "items": {
                    "type": "object",
                    "properties": {
                        "question": {"type": "string"},
                        "header": {"type": "string", "description": "Tema, en una o dos palabras."},
                        "options": {"type": "array", "minItems": 2, "maxItems": 4, "items": {
                            "type": "object",
                            "properties": {"label": {"type": "string"}, "description": {"type": "string"}},
                            "required": ["label"],
                        }},
                        "multiSelect": {"type": "boolean"},
                    },
                    "required": ["question", "options"],
                }}},
                "required": ["questions"],
            },
        }));
    }
    // Las skills de un complemento nombran a sus agentes. Claude los corre con su propia herramienta.
    let theirs = parent.provider != ProviderId::Claude && crate::skills::plugins_with_agents(home);
    if theirs || !agents.is_empty() {
        all.push(tool(agents, theirs));
    }
    all.push(flow::tool(home, parent));
    all
}

fn project_files(project: &Path) -> Vec<String> {
    crate::skills::entries(&project.join(".kravn/files")).iter().filter_map(|p| Some(p.file_name()?.to_str()?.to_string())).collect()
}

fn page(project: &Path, name: &str, from: usize) -> Result<String> {
    // Solo los de la lista: el nombre no puede llevar a otra carpeta.
    if !project_files(project).iter().any(|f| f == name) {
        bail!("No hay un archivo «{name}» en este proyecto");
    }
    let text = crate::attach::text(&project.join(".kravn/files").join(name))?;
    let part: String = text.chars().skip(from).take(PAGE).collect();
    let next = from + PAGE;
    Ok(if text.chars().nth(next).is_some() { format!("{part}\n[Sigue: pedilo con from={next}]") } else { part })
}

fn tool(agents: &[Agent], theirs: bool) -> Value {
    let mut tool = json!({
        "name": TOOL,
        "description": "Delega una tarea en un agente del proyecto, que trabaja aparte con su propio modelo y devuelve el resultado. Se pueden pedir varios a la vez.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "agent": {"type": "string", "enum": agents.iter().map(|a| &a.name).collect::<Vec<_>>(), "description": agents.iter().map(|a| format!("{}: {}", a.name, a.description)).collect::<Vec<_>>().join("\n")},
                "task": {"type": "string", "description": "Pedido completo. El agente no ve esta conversación."},
            },
            "required": ["agent", "task"],
        },
    });
    if theirs {
        let agent = &mut tool["inputSchema"]["properties"]["agent"];
        agent.as_object_mut().unwrap().remove("enum");
        agent["description"] = json!(format!("{}\nTambién los de un complemento que nombre la skill que estás siguiendo, como `complemento:agente`.", agent["description"].as_str().unwrap_or_default()).trim());
    }
    tool
}

/// Une la entrada y salida estándar con el socket del núcleo.
pub async fn bridge(socket: &Path) -> Result<()> {
    let (mut read, mut write) = Stream::connect(socket).await?.into_split();
    let (mut stdin, mut stdout) = (tokio::io::stdin(), tokio::io::stdout());
    tokio::select! {
        r = tokio::io::copy(&mut stdin, &mut write) => r?,
        r = tokio::io::copy(&mut read, &mut stdout) => r?,
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un `claude` simulado en una carpeta temporal.
    fn factory(home: &Path) -> Factory {
        crate::support::fake(home, "claude", "claude", &home.join("log"));
        let env = detect::Env { home: home.into(), path: vec![home.into()], ollama_url: "http://127.0.0.1:1".into() };
        Factory::new(env, "/no/existe".into(), home.into())
    }

    #[test]
    fn project_files_are_read_by_parts_and_never_outside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".kravn/files")).unwrap();
        std::fs::write(dir.path().join("secreto.txt"), "x").unwrap();
        std::fs::write(dir.path().join(".kravn/files/marca.md"), "ñ".repeat(PAGE + 5)).unwrap();
        assert_eq!(project_files(dir.path()), ["marca.md"]);
        assert!(page(dir.path(), "marca.md", 0).unwrap().ends_with(&format!("from={PAGE}]")));
        assert_eq!(page(dir.path(), "marca.md", PAGE).unwrap(), "ñ".repeat(5));
        assert!(page(dir.path(), "../../secreto.txt", 0).is_err());
    }

    #[tokio::test]
    async fn an_agent_runs_with_its_model_and_its_permissions_reach_the_panel() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("p");
        std::fs::create_dir_all(cwd.join(".kravn/agents")).unwrap();
        std::fs::write(cwd.join(".kravn/agents/a.md"), "---\nname: a\ndescription: d\nmodel: claude/haiku\ntools: Read, Bash\n---\nSOLO-A").unwrap();
        std::fs::write(cwd.join(".kravn/agents/g.md"), "---\nname: g\ndescription: d\nmodel: mistral/x\n---\nx").unwrap();
        let parent = Parent { provider: ProviderId::Codex, model: "gpt".into(), mode: Mode::Ask, cwd: cwd.clone(), project: cwd.clone(), agents: crate::agents::list(home.path(), &cwd) };
        let (events, mut seen) = unbounded_channel();
        let host = Host::start(factory(home.path()), "c".into(), events, Arc::default(), parent, Arc::default(), unbounded_channel().0).unwrap();
        let (read, mut write) = Stream::connect(host.socket()).await.unwrap().into_split();
        let mut lines = BufReader::new(read).lines();
        let mut call = async |id: u32, method: &str, params: Value| {
            write.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).as_bytes()).await.unwrap();
        };
        let mut answer = async || -> Value {
            let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await.unwrap().unwrap().unwrap();
            serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
        };
        call(1, "initialize", json!({"protocolVersion": "2025-06-18"})).await;
        assert_eq!(answer().await["protocolVersion"], "2025-06-18");
        call(2, "tools/list", json!({})).await;
        let tools = answer().await["tools"].take();
        let own = tools.as_array().unwrap().iter().find(|t| t["name"] == TOOL).unwrap();
        assert_eq!(own["inputSchema"]["properties"]["agent"]["enum"], json!(["a", "g"]));

        call(3, "tools/call", json!({"name": TOOL, "arguments": {"agent": "a", "task": "hola"}})).await;
        assert_eq!(answer().await, json!({"content": [{"type": "text", "text": "hola"}], "isError": false}));
        let log = std::fs::read_to_string(home.path().join("log")).unwrap();
        assert!(log.contains("SOLO-A") && log.contains("\"haiku\"") && log.contains("\"Read,Bash\""), "{log}");

        call(4, "tools/call", json!({"name": TOOL, "arguments": {"agent": "a", "task": "permiso"}})).await;
        let id = loop {
            match tokio::time::timeout(Duration::from_secs(10), seen.recv()).await.unwrap().unwrap() {
                Event::Permission { id, title, .. } => break (id, title),
                _ => {}
            }
        };
        assert!(id.0.starts_with("agent-") && id.1.starts_with("a: "), "{id:?}");
        assert!(!host.decide("0", Decision::Allow));
        assert!(host.decide(&id.0, Decision::Allow));
        answer().await;
        assert!(std::fs::read_to_string(home.path().join("log")).unwrap().contains("\"allow\""));

        for (id, agent, expected) in [(5, "g", "mistral/x"), (6, "nadie", "Hay: a, g")] {
            call(id, "tools/call", json!({"name": TOOL, "arguments": {"agent": agent, "task": "x"}})).await;
            let r = answer().await;
            assert!(r["isError"] == true && r["content"][0]["text"].as_str().unwrap().contains(expected), "{r}");
        }

        call(7, "tools/call", json!({"name": TOOL, "arguments": {"agent": "a", "task": "permiso"}})).await;
        while !matches!(tokio::time::timeout(Duration::from_secs(10), seen.recv()).await.unwrap().unwrap(), Event::Permission { .. }) {}
        host.stop();
        assert!(answer().await["content"][0]["text"].as_str().unwrap().contains("Lo detuvo el usuario"));
        assert!(host.runs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_terminal_command_follows_the_rules() {
        let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let parent = Parent { provider: ProviderId::Codex, model: "gpt".into(), mode: Mode::Ask, cwd: dir.path().into(), project: dir.path().into(), agents: vec![] };
        let (events, mut rx) = unbounded_channel();
        let host = Host::start(factory(home.path()), "c".into(), events, Arc::default(), parent, Arc::default(), unbounded_channel().0).unwrap();
        let rules = dir.path().join(".claude/settings.json");
        std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
        std::fs::write(&rules, r#"{"permissions":{"allow":["Bash(ls:*)"],"deny":["Bash(rm:*)"]}}"#).unwrap();
        assert!(host.terminal("ls -a").await.is_ok());
        assert!(host.terminal("ls; rm x").await.unwrap_err().to_string().contains("Bash(rm:*)"));
        // Lo demás lo decide el usuario.
        for (say, ok) in [(Decision::Allow, true), (Decision::Deny, false)] {
            let (h, job) = (host.clone(), host.clone());
            let job = tokio::spawn(async move { job.terminal("npm test").await.is_ok() });
            let id = loop {
                if let Event::Permission { id, detail, .. } = rx.recv().await.unwrap() {
                    assert_eq!(detail, "npm test");
                    break id;
                }
            };
            h.decide(&id, say);
            assert_eq!(job.await.unwrap(), ok);
        }
        // Un chat prohíbe todos los comandos; en una terminal valen las reglas del usuario.
        std::fs::write(&rules, r#"{"permissions":{"deny":["Bash"]}}"#).unwrap();
        host.set_mode(Mode::Bypass);
        assert!(host.terminal("npm test").await.is_ok());
        host.set_mode(Mode::Plan);
        assert!(host.terminal("ls").await.is_err());
    }

    #[tokio::test]
    async fn the_browser_asks_in_the_conversation() {
        let home = tempfile::tempdir().unwrap();
        let parent = Parent { provider: ProviderId::Codex, model: "gpt".into(), mode: Mode::Ask, cwd: home.path().into(), project: home.path().into(), agents: vec![] };
        let (events, mut seen) = unbounded_channel();
        let host = Host::start(factory(home.path()), "c".into(), events, Arc::default(), parent, Arc::default(), unbounded_channel().0).unwrap();
        let (read, mut write) = Stream::connect(host.socket()).await.unwrap().into_split();
        let mut lines = BufReader::new(read).lines();
        for (answers, expected) in [(Some(vec![vec!["Sí".to_string()]]), json!([["Sí"]])), (None, Value::Null), (None, json!("once"))] {
            let ask = json!({"id": 1, "method": QUESTION, "params": {"questions": [{"question": "¿Puede?", "options": [{"label": "Sí"}]}]}});
            write.write_all(format!("{ask}\n").as_bytes()).await.unwrap();
            let Event::Question { chat, id, questions } = tokio::time::timeout(Duration::from_secs(10), seen.recv()).await.unwrap().unwrap() else { panic!() };
            assert_eq!((chat.as_str(), questions[0].text.as_str(), questions[0].options[0].label.as_str()), ("c", "¿Puede?", "Sí"));
            // Sin respuesta, como cuando se detiene el pedido.
            if answers.is_some() { host.answer(&id, answers).unwrap() } else if expected.is_null() { host.stop() } else { assert_eq!(host.set_mode(Mode::Bypass), [id]) }
            let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await.unwrap().unwrap().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["result"], expected);
        }
    }

    #[tokio::test]
    async fn without_permissions_only_the_users_rules_are_asked() {
        let home = tempfile::tempdir().unwrap();
        let parent = Parent { provider: ProviderId::Codex, model: "gpt".into(), mode: Mode::Ask, cwd: home.path().into(), project: home.path().into(), agents: vec![] };
        let (events, mut seen) = unbounded_channel();
        let host = Host::start(factory(home.path()), "c".into(), events, Arc::default(), parent, Arc::default(), unbounded_channel().0).unwrap();
        let (read, mut write) = Stream::connect(host.socket()).await.unwrap().into_split();
        let mut lines = BufReader::new(read).lines();
        let wait = Duration::from_secs(10);
        // Pregunta en «Preguntar»; al pasar a «Sin permisos» la pendiente se contesta sola y la siguiente ni aparece.
        for asked in [true, false] {
            let ask = json!({"id": 1, "method": crate::guard::CONFIRM, "params": {"title": "Confirmar en DBine", "detail": "command+Enter", "own": true}});
            write.write_all(format!("{ask}\n").as_bytes()).await.unwrap();
            if asked {
                let Event::Permission { id, .. } = tokio::time::timeout(wait, seen.recv()).await.unwrap().unwrap() else { panic!() };
                assert_eq!(host.set_mode(Mode::Bypass), [id]);
            }
            let line = tokio::time::timeout(wait, lines.next_line()).await.unwrap().unwrap().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["result"], true);
        }
        assert!(seen.try_recv().is_err() && host.confirmed.lock().unwrap().is_empty());
        // Una regla «preguntar» del usuario sigue preguntando, y cambiar de modo no la contesta.
        let ask = json!({"id": 2, "method": crate::guard::CONFIRM, "params": {"title": "Regla", "detail": "git push"}});
        write.write_all(format!("{ask}\n").as_bytes()).await.unwrap();
        let Event::Permission { id, .. } = tokio::time::timeout(wait, seen.recv()).await.unwrap().unwrap() else { panic!() };
        assert!(host.set_mode(Mode::Bypass).is_empty());
        host.decide(&id, Decision::Deny);
        let line = tokio::time::timeout(wait, lines.next_line()).await.unwrap().unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["result"], false);
    }

    #[test]
    fn a_family_means_its_newest_model() {
        let all = ["gpt-6-sol", "gpt-6.1-terra", "gpt-6.10-sol", "gpt-6.2-sol", "gpt-consol"];
        assert_eq!(newest(all.into_iter(), "sol").as_deref(), Some("gpt-6.10-sol"));
        assert_eq!(newest(all.into_iter(), "terra").as_deref(), Some("gpt-6.1-terra"));
        assert_eq!(newest(all.into_iter(), "luna"), None);
    }
}
