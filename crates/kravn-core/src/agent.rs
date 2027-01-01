//! El agente: un solo programa, siempre prendido, al que se conectan la app, el editor y el navegador.
//!
//! No habla con los modelos. Cada pantalla tiene su propio proceso de trabajo (`Hub`), y el agente reparte: lleva cada
//! pedido al proceso que tiene esa conversación y sus respuestas a todas las pantallas que la muestran. Si una pantalla
//! se cierra, su trabajo sigue. Si el agente se cae, los trabajos terminan igual y quedan en el historial.
//!
//! Con las pantallas habla por un socket que solo puede abrir el usuario, un JSON por línea. La primera es `Hello`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use kravn_protocol::ASIDE;

use crate::os::{self, Listener, Stream};

/// Cuándo se compiló, en segundos desde 1970: manda el agente más nuevo.
pub const BUILD: u64 = parse(env!("KRAVN_BUILD"));
/// Una conversación libre que nadie mira se cierra después de esto. Abrirla de nuevo la retoma.
const IDLE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_secs(3);
/// Cuánto se espera a que el agente arranque.
const START: Duration = Duration::from_secs(8);

/// Llegó una línea de la pantalla.
const GOT: &str = r#"{"type":"got"}"#;

const fn parse(text: &str) -> u64 {
    let (b, mut i, mut n) = (text.as_bytes(), 0, 0);
    while i < b.len() {
        n = n * 10 + (b[i] - b'0') as u64;
        i += 1;
    }
    n
}

/// Lo primero que dice una pantalla.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub build: u64,
    /// Su propio programa: con ese se hace su trabajo, así panel y núcleo son siempre de la misma versión.
    pub exe: PathBuf,
    /// El entorno de quien la abrió: el PATH, el Python del proyecto, los ajustes.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Las que ya mostraba, si se está reconectando.
    #[serde(default)]
    pub chats: Vec<String>,
    /// No conversa: recibe el estado de todas y puede apagar el agente.
    #[serde(default)]
    pub watch: bool,
}

impl Hello {
    pub fn new(exe: PathBuf, env: BTreeMap<String, String>) -> Self {
        Hello { build: BUILD, exe, env, chats: vec![], watch: false }
    }

    /// Con el entorno de este programa.
    pub fn from_here() -> Result<Self> {
        let env = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
        Ok(Self::new(std::env::current_exe()?, env))
    }
}

/// Una conversación en marcha o que alguien está mirando.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub chat: String,
    pub cwd: String,
    pub title: String,
    pub busy: bool,
    /// Espera un permiso o una respuesta.
    pub waiting: bool,
    /// Hay una pantalla que la muestra.
    pub seen: bool,
}

pub fn socket(data: &Path) -> PathBuf {
    data.join("agent.sock")
}

enum In {
    Joined(u64, Hello, UnboundedSender<String>),
    Said(u64, String),
    Left(u64),
    Worker(u64, String),
    Ended(u64),
}

struct Screen {
    hello: Hello,
    tx: UnboundedSender<String>,
    worker: Option<u64>,
    /// Pidió abrirlas y todavía no llegaron.
    opening: HashSet<String>,
}

struct Worker {
    /// `None` al cerrarla: termina lo que tenga y sale.
    tx: UnboundedSender<String>,
    pid: u32,
    screen: Option<u64>,
}

struct Live {
    worker: u64,
    cwd: String,
    title: String,
    busy: bool,
    mode: Value,
    /// Lo que espera respuesta, para mostrarlo en una pantalla que se abre después.
    pending: Vec<(String, String)>,
    since: Instant,
}

/// Atiende hasta que lo apagan o lo reemplaza uno más nuevo. Si ya hay otro, vuelve enseguida.
/// `build`: qué versión es. `program`: con qué se atiende cada conversación.
pub async fn serve(data: &Path, build: u64, program: PathBuf) -> Result<()> {
    std::fs::create_dir_all(data)?;
    let lock = File::create(data.join("agent.lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let _ = std::fs::write(data.join("agent.pid"), std::process::id().to_string());
    let path = socket(data);
    let _ = std::fs::remove_file(&path);
    let listener = Listener::bind(&path).with_context(|| format!("No se pudo abrir {}", path.display()))?;
    let (tx, mut rx) = unbounded_channel();
    let mut agent = Agent { tx: tx.clone(), next: 0, screens: HashMap::new(), workers: HashMap::new(), live: HashMap::new(), shown: HashMap::new(), told: String::new(), build, program, retired: false, quit: false };
    let mut open = Some((listener, lock));
    let mut tick = tokio::time::interval(TICK);
    let mut next = 0;
    loop {
        tokio::select! {
            // Primero lo que ya llegó: el estado queda al día antes de sumar otra pantalla.
            biased;
            Some(m) = rx.recv() => agent.take(m),
            Ok(stream) = async { match &open { Some((l, _)) => l.accept().await, None => std::future::pending().await } } => {
                next += 1;
                tokio::spawn(screen(next, stream, tx.clone()));
            }
            _ = tick.tick() => {
                // Si alguien borró el socket, ya nadie puede llegar: que se pueda prender otro.
                agent.retired |= !path.exists();
                agent.tidy()
            }
        }
        agent.tell();
        if agent.quit {
            let _ = std::fs::remove_file(&path);
            // Que lleguen las despedidas.
            tokio::time::sleep(Duration::from_millis(200)).await;
            return Ok(());
        }
        if agent.retired {
            if open.take().is_some() {
                let _ = std::fs::remove_file(&path);
                agent.told.clear();
            }
            if agent.screens.is_empty() && agent.workers.is_empty() {
                return Ok(());
            }
        }
    }
}

async fn screen(id: u64, stream: Stream, to: UnboundedSender<In>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let Ok(Some(first)) = lines.next_line().await else { return };
    let Ok(hello) = serde_json::from_str::<Hello>(&first) else { return };
    let (tx, mut rx) = unbounded_channel::<String>();
    let _ = to.send(In::Joined(id, hello, tx));
    let out = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                break;
            }
        }
    });
    tokio::pin!(out);
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => drop(to.send(In::Said(id, line))),
                _ => break,
            },
            // El agente la soltó.
            _ = &mut out => break,
        }
    }
    let _ = to.send(In::Left(id));
}

struct Agent {
    tx: UnboundedSender<In>,
    next: u64,
    screens: HashMap<u64, Screen>,
    workers: HashMap<u64, Worker>,
    live: HashMap<String, Live>,
    /// Qué pantallas muestran cada conversación, esté en marcha o no.
    shown: HashMap<String, HashSet<u64>>,
    /// Lo último que se les dijo a los que miran el estado.
    told: String,
    build: u64,
    /// El de esta versión: una ventana sin recargar todavía trae el de antes.
    program: PathBuf,
    retired: bool,
    quit: bool,
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

impl Agent {
    fn take(&mut self, m: In) {
        match m {
            In::Joined(id, hello, tx) => {
                // Llegó una versión más nueva: que atienda la suya. Lo que está en curso acá termina acá.
                if self.retired || hello.build > self.build {
                    self.retired = true;
                    let _ = tx.send(json!({"type": "retired"}).to_string());
                    return;
                }
                let _ = tx.send(json!({"type": "welcome", "build": self.build, "pid": std::process::id()}).to_string());
                for c in &hello.chats {
                    self.shown.entry(c.clone()).or_default().insert(id);
                }
                let watch = hello.watch;
                self.screens.insert(id, Screen { hello, tx, worker: None, opening: HashSet::new() });
                if watch {
                    self.told.clear();
                } else {
                    self.worker_of(id);
                }
            }
            In::Said(id, line) => {
                // Para que la pantalla no la repita si el agente se cae.
                self.send(id, GOT);
                self.said(id, line)
            }
            In::Left(id) => self.left(id),
            In::Worker(id, line) => self.heard(id, line),
            In::Ended(id) => self.ended(id),
        }
    }

    /// El proceso de esa pantalla, que se inicia si falta.
    fn worker_of(&mut self, screen: u64) -> Option<u64> {
        let s = self.screens.get_mut(&screen)?;
        if s.worker.is_some_and(|w| self.workers.contains_key(&w)) {
            return s.worker;
        }
        // Con el de este agente, que es el más nuevo de los que se conectaron. El de la ventana, solo si ese ya no está.
        let own = crate::place::now(&self.program);
        let program = if own.exists() { own } else { crate::place::now(&s.hello.exe) };
        let mut cmd = std::process::Command::new(program);
        // Lo que está en curso termina aunque se cierre el agente.
        os::apart(cmd.arg("work").env_clear().envs(&s.hello.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()));
        let started = tokio::process::Command::from(cmd).spawn();
        let mut child = match started {
            Ok(c) => c,
            Err(e) => {
                let _ = s.tx.send(json!({"type": "error", "chat": null, "message": format!("El núcleo de Kravn se cerró: {e}. Volvé a enviar el mensaje para reiniciarlo.")}).to_string());
                return None;
            }
        };
        self.next += 1;
        let id = self.next;
        let (tx, mut rx) = unbounded_channel::<String>();
        let mut stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let pid = child.id().unwrap_or_default();
        let to = self.tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = to.send(In::Worker(id, line));
            }
            let _ = to.send(In::Ended(id));
            let _ = child.wait().await;
        });
        let _ = s.tx.send(json!({"type": "connected", "worker": pid}).to_string());
        s.worker = Some(id);
        self.workers.insert(id, Worker { tx, pid, screen: Some(screen) });
        Some(id)
    }

    fn send(&self, screen: u64, line: &str) {
        if let Some(s) = self.screens.get(&screen) {
            let _ = s.tx.send(line.into());
        }
    }

    fn give(&self, worker: Option<u64>, line: String) {
        if let Some(w) = worker.and_then(|w| self.workers.get(&w)) {
            let _ = w.tx.send(line);
        }
    }

    /// A las demás pantallas que muestran la conversación.
    fn others(&self, chat: &str, me: u64, v: Value) {
        let line = v.to_string();
        for s in self.shown.get(chat).into_iter().flatten().filter(|s| **s != me) {
            self.send(*s, &line);
        }
    }

    fn show(&mut self, chat: &str, screen: u64) {
        self.shown.entry(chat.into()).or_default().insert(screen);
    }

    fn hide(&mut self, chat: &str, screen: u64) {
        if let Some(all) = self.shown.get_mut(chat) {
            all.remove(&screen);
            if all.is_empty() {
                self.shown.remove(chat);
            }
        }
        if let Some(l) = self.live.get_mut(chat) {
            l.since = Instant::now();
        }
    }

    /// El proceso que tiene la conversación o, si no está en marcha, el de quien pide.
    fn owner(&mut self, chat: &str, screen: u64) -> Option<u64> {
        match self.live.get(chat).map(|l| l.worker).filter(|w| self.workers.contains_key(w)) {
            Some(w) => Some(w),
            None => self.worker_of(screen),
        }
    }

    fn said(&mut self, me: u64, line: String) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { return };
        let chat = text(&v, "chat");
        match v["type"].as_str().unwrap_or_default() {
            "quit" => {
                for (chat, l) in self.live.iter().filter(|(_, l)| l.busy) {
                    self.give(Some(l.worker), json!({"type": "stop", "chat": chat}).to_string());
                }
                for s in self.screens.values() {
                    let _ = s.tx.send(json!({"type": "bye"}).to_string());
                }
                self.quit = true;
            }
            // El editor viejo avisa así que se cierra. Ahora el trabajo sigue.
            "detach" => {}
            "open_chat" => {
                if let Some(s) = self.screens.get_mut(&me) {
                    s.opening.insert(chat.clone());
                }
                let to = self.owner(&chat, me);
                self.give(to, line);
            }
            "fork_chat" => {
                if let Some(s) = self.screens.get_mut(&me) {
                    s.opening.insert(text(&v, "new"));
                }
                let to = self.worker_of(me);
                self.give(to, line);
            }
            "send" | "aside" => {
                let chat = if v["type"] == "aside" { text(&v, "id") } else { chat };
                self.show(&chat, me);
                let Some(worker) = self.owner(&chat, me) else {
                    return self.send(me, &json!({"type": "done", "chat": chat}).to_string());
                };
                let shown: Vec<&Value> = v["attachments"].as_array().into_iter().flatten().filter(|a| a["open"] != true).collect();
                self.others(&chat, me, json!({"type": "asked", "chat": chat, "text": v["text"], "provider": v["provider"], "model": v["model"], "mode": v["mode"], "attachments": shown}));
                let files: Vec<kravn_protocol::Attachment> = serde_json::from_value(v["attachments"].clone()).unwrap_or_default();
                let first = || crate::attach::named(&text(&v, "text"), &files).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
                let l = self.live.entry(chat).or_insert_with(|| Live { worker, cwd: text(&v, "cwd"), title: first(), busy: true, mode: Value::Null, pending: vec![], since: Instant::now() });
                (l.worker, l.busy, l.mode) = (worker, true, v["mode"].clone());
                self.give(Some(worker), line);
            }
            // Tiene la conversación a la vista: si otra sesión la pone a trabajar, se entera.
            "ready" => {
                self.show(&chat, me);
                let Some(worker) = self.owner(&chat, me) else { return };
                self.live.entry(chat).or_insert_with(|| Live { worker, cwd: text(&v, "cwd"), title: text(&v, "title"), busy: false, mode: v["mode"].clone(), pending: vec![], since: Instant::now() });
                self.give(Some(worker), line);
            }
            "decide" | "answer" => {
                let id = v["permission"].as_str().or(v["question"].as_str()).unwrap_or_default().to_string();
                if let Some(l) = self.live.get_mut(&chat) {
                    l.pending.retain(|p| p.0 != id);
                }
                self.others(&chat, me, json!({"type": "settled", "chat": chat, "id": id}));
                let to = self.owner(&chat, me);
                self.give(to, line);
            }
            "mode" => {
                if let Some(l) = self.live.get_mut(&chat) {
                    l.mode = v["mode"].clone();
                }
                self.others(&chat, me, json!({"type": "moded", "chat": chat, "mode": v["mode"]}));
                let to = self.owner(&chat, me);
                self.give(to, line);
            }
            "again" | "stop" | "restore" | "merge" => {
                let to = self.owner(&chat, me);
                self.give(to, line);
            }
            "close" => {
                self.hide(&chat, me);
                // Con trabajo en curso, o si otra pantalla la muestra, sigue abierta.
                let alone = !self.shown.contains_key(&chat);
                if let Some(l) = self.live.get(&chat).filter(|l| alone && (!l.busy || chat.starts_with(ASIDE))) {
                    self.give(Some(l.worker), line);
                    self.live.remove(&chat);
                }
            }
            "delete_chat" => {
                let to = self.worker_of(me);
                if self.shown.get(&chat).is_some_and(|s| s.iter().any(|s| *s != me)) {
                    self.send(me, &json!({"type": "error", "chat": null, "message": "Esa conversación está abierta en otra pantalla. Cerrala ahí para borrarla."}).to_string());
                    return self.give(to, json!({"type": "list_chats", "cwd": v["cwd"]}).to_string());
                }
                self.hide(&chat, me);
                if let Some(l) = self.live.remove(&chat) {
                    self.give(Some(l.worker), json!({"type": "close", "chat": chat}).to_string());
                }
                self.give(to, line);
            }
            kind => {
                if kind == "sign_in" {
                    let at = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs();
                    eprintln!("{at}: una pantalla pidió iniciar sesión en {}", v["provider"]);
                }
                if let (true, Some(l), Some(t)) = (kind == "edit_chat", self.live.get_mut(&chat), v["title"].as_str()) {
                    l.title = t.into();
                }
                let to = self.worker_of(me);
                self.give(to, line);
            }
        }
    }

    fn heard(&mut self, worker: u64, line: String) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { return };
        let (kind, chat) = (v["type"].as_str().unwrap_or_default(), text(&v, "chat"));
        if kind == "history" {
            return self.history(worker, chat, &v, &line);
        }
        let id = text(&v, "id");
        if let Some(l) = self.live.get_mut(&chat).filter(|l| l.worker == worker) {
            match kind {
                "started" => l.busy = true,
                "done" => {
                    (l.busy, l.since) = (false, Instant::now());
                    l.pending.clear();
                }
                "permission" | "question" => l.pending.push((id, line.clone())),
                "settled" => l.pending.retain(|p| p.0 != id),
                _ => {}
            }
            for s in self.shown.get(&chat).into_iter().flatten() {
                self.send(*s, &line);
            }
        } else if let Some(s) = self.workers.get(&worker).and_then(|w| w.screen) {
            self.send(s, &line);
        }
    }

    /// Una conversación con todo lo hablado: a quien la pidió. Desde ahí le llega lo que siga pasando.
    fn history(&mut self, worker: u64, chat: String, v: &Value, line: &str) {
        let mut to: Vec<u64> = self.screens.iter_mut().filter_map(|(id, s)| s.opening.remove(&chat).then_some(*id)).collect();
        if to.is_empty() {
            // El avance de una que sigue en un proceso de antes del agente.
            to = self.shown.get(&chat).into_iter().flatten().copied().collect();
        }
        for s in to {
            self.show(&chat, s);
            self.send(s, line);
            let Some(l) = self.live.get_mut(&chat).filter(|l| l.worker == worker) else { continue };
            l.title = text(v, "title");
            let (mode, pending) = (l.mode.clone(), l.pending.clone());
            if let Some(w) = self.workers.get(&worker) {
                self.send(s, &json!({"type": "connected", "worker": w.pid}).to_string());
            }
            self.send(s, &json!({"type": "moded", "chat": chat, "mode": mode}).to_string());
            for (_, p) in pending {
                self.send(s, &p);
            }
        }
    }

    fn left(&mut self, id: u64) {
        let Some(s) = self.screens.remove(&id) else { return };
        for chat in self.shown.iter().filter(|(_, all)| all.contains(&id)).map(|(c, _)| c.clone()).collect::<Vec<_>>() {
            self.hide(&chat, id);
        }
        if let Some(w) = s.worker.and_then(|w| self.workers.get_mut(&w)) {
            w.screen = None;
        }
        self.tidy();
    }

    /// Un proceso de trabajo terminó. Si tenía conversaciones, fue sin que se lo pidieran.
    fn ended(&mut self, id: u64) {
        self.workers.remove(&id);
        let lost: Vec<String> = self.live.iter().filter(|(_, l)| l.worker == id).map(|(c, _)| c.clone()).collect();
        for chat in lost {
            let busy = self.live.remove(&chat).is_some_and(|l| l.busy);
            for s in self.shown.get(&chat).into_iter().flatten().filter(|_| busy) {
                self.send(*s, &json!({"type": "error", "chat": chat, "message": "El núcleo de Kravn se cerró. Volvé a enviar el mensaje para reiniciarlo."}).to_string());
                self.send(*s, &json!({"type": "done", "chat": chat}).to_string());
            }
        }
    }

    fn tidy(&mut self) {
        // Reemplazado: suelta a cada pantalla cuando no tiene nada en curso, y ella se conecta al nuevo.
        if self.retired {
            let working: HashSet<u64> = self.shown.iter().filter(|(c, _)| self.live.get(*c).is_some_and(|l| l.busy)).flat_map(|(_, s)| s.iter().copied()).collect();
            let free: Vec<u64> = self.screens.keys().filter(|s| !working.contains(s)).copied().collect();
            for s in free {
                self.left_quietly(s);
            }
        }
        let wait = if self.retired { Duration::ZERO } else { IDLE };
        let old: Vec<String> = self.live.iter().filter(|(c, l)| !l.busy && l.pending.is_empty() && !self.shown.contains_key(*c) && l.since.elapsed() >= wait).map(|(c, _)| c.clone()).collect();
        for chat in old {
            if let Some(l) = self.live.remove(&chat) {
                self.give(Some(l.worker), json!({"type": "close", "chat": chat}).to_string());
            }
        }
        // Al soltar su entrada, el proceso termina.
        self.workers.retain(|id, w| w.screen.is_some() || self.live.values().any(|l| l.worker == *id));
    }

    fn left_quietly(&mut self, id: u64) {
        let Some(s) = self.screens.remove(&id) else { return };
        for all in self.shown.values_mut() {
            all.remove(&id);
        }
        self.shown.retain(|_, all| !all.is_empty());
        if let Some(w) = s.worker.and_then(|w| self.workers.get_mut(&w)) {
            w.screen = None;
        }
    }

    /// El estado, para la app.
    fn tell(&mut self) {
        if !self.screens.values().any(|s| s.hello.watch) {
            return;
        }
        let mut all: Vec<Status> = self.live.iter().filter(|(c, _)| !c.starts_with(ASIDE)).map(|(c, l)| Status {
            chat: c.clone(), cwd: l.cwd.clone(), title: l.title.clone(), busy: l.busy, waiting: !l.pending.is_empty(), seen: self.shown.contains_key(c),
        }).collect();
        all.sort_by(|a, b| a.chat.cmp(&b.chat));
        let line = json!({"type": "status", "chats": all}).to_string();
        if line != self.told {
            for s in self.screens.values().filter(|s| s.hello.watch) {
                let _ = s.tx.send(line.clone());
            }
            self.told = line;
        }
    }
}

/// Las dos puntas de una conexión con el agente. `rx` se termina si el agente se cierra.
pub struct Link {
    pub tx: UnboundedSender<String>,
    pub rx: UnboundedReceiver<String>,
}

/// Se conecta y, si no hay agente o es más viejo, prende el de `hello.exe`.
pub async fn connect(data: &Path, hello: &Hello) -> Result<Link> {
    let end = Instant::now() + START;
    let mut started = None::<Instant>;
    loop {
        if let Some(link) = greet(data, hello).await {
            return Ok(link);
        }
        if Instant::now() > end {
            anyhow::bail!("El agente de Kravn no contesta");
        }
        // El que se retira puede tardar en soltar el lugar: se vuelve a intentar.
        if started.is_none_or(|s| s.elapsed() > Duration::from_secs(1)) {
            launch(data, hello)?;
            started = Some(Instant::now());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn greet(data: &Path, hello: &Hello) -> Option<Link> {
    let (read, mut write) = Stream::connect(socket(data)).await.ok()?.into_split();
    write.write_all(format!("{}\n", serde_json::to_string(hello).ok()?).as_bytes()).await.ok()?;
    let mut lines = BufReader::new(read).lines();
    let first = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.ok()?.ok()??;
    if serde_json::from_str::<Value>(&first).ok()?["type"] != "welcome" {
        return None;
    }
    let (tx, mut out) = unbounded_channel::<String>();
    let (to, rx) = unbounded_channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => if to.send(line).is_err() { return },
                    _ => return,
                },
                line = out.recv() => match line {
                    Some(line) => if write.write_all(format!("{line}\n").as_bytes()).await.is_err() { return },
                    None => return,
                },
            }
        }
    });
    Some(Link { tx, rx })
}

fn launch(data: &Path, hello: &Hello) -> Result<()> {
    std::fs::create_dir_all(data)?;
    let log = data.join("agent.log");
    let small = log.metadata().is_ok_and(|m| m.len() < 1 << 20);
    let log = File::options().create(true).write(true).append(small).truncate(!small).open(log)?;
    let mut cmd = std::process::Command::new(crate::place::now(&hello.exe));
    // Desde su propia carpeta: no traba el disco ni la carpeta del proyecto.
    os::apart(cmd.arg("agent").env_clear().envs(&hello.env).current_dir(data).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log));
    let mut child = cmd.spawn().context("No se pudo iniciar el agente de Kravn")?;
    // Sin esperarlo, al cerrarse quedaría anotado como un proceso muerto.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Lo que una pantalla tiene abierto, para seguir igual si el agente se cambia o se cae.
#[derive(Default)]
struct Open {
    /// Carpeta y si está trabajando.
    chats: HashMap<String, (String, bool)>,
    /// Con qué se anota cada una para que las otras sesiones la vean.
    ready: HashMap<String, Value>,
    /// El inicio de sesión que espera al navegador. Lo atiende el proceso de la pantalla: si cambia, hay que pedirlo de nuevo.
    sign_in: Option<String>,
}

impl Open {
    /// Lo primero que se le dice a un agente recién prendido.
    fn again(&self) -> Vec<String> {
        let busy = self.chats.iter().filter(|(_, c)| c.1).map(|(chat, (cwd, _))| json!({"type": "open_chat", "cwd": cwd, "chat": chat}));
        // La que trabaja se anota cuando termina, al llegar su historial.
        let idle = self.ready.iter().filter(|(chat, _)| self.chats.get(*chat).is_none_or(|c| !c.1)).map(|(_, r)| r.clone());
        busy.chain(idle).map(|v| v.to_string()).chain(self.sign_in.clone()).collect()
    }

    fn said(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        let chat = text(&v, "chat");
        match v["type"].as_str().unwrap_or_default() {
            "ready" => drop(self.ready.insert(chat, v)),
            "mode" => if let Some(r) = self.ready.get_mut(&chat) {
                r["mode"] = v["mode"].clone();
            },
            "send" => {
                if !chat.starts_with(ASIDE) {
                    let mut r = json!({"type": "ready", "chat": chat, "title": ""});
                    for key in ["provider", "model", "mode", "effort", "cwd"] {
                        r[key] = v[key].clone();
                    }
                    self.ready.insert(chat.clone(), r);
                }
                self.chats.insert(chat, (text(&v, "cwd"), true));
            }
            "open_chat" => drop(self.chats.entry(chat).or_insert((text(&v, "cwd"), false))),
            "sign_in" => self.sign_in = Some(line.into()),
            "cancel_sign_in" => self.sign_in = None,
            "close" | "delete_chat" => drop((self.chats.remove(&chat), self.ready.remove(&chat))),
            _ => {}
        }
    }

    fn heard(&mut self, v: &Value) {
        if v["type"] == "sign_in" && v["step"]["kind"] != "waiting" {
            self.sign_in = None;
        }
        if let Some(c) = v["chat"].as_str().and_then(|c| self.chats.get_mut(c)) {
            match v["type"].as_str().unwrap_or_default() {
                "started" | "asked" => c.1 = true,
                "done" => c.1 = false,
                "history" => c.1 = v["running"] == true,
                _ => {}
            }
        }
    }
}

/// Une una pantalla con el agente: `from` trae lo que pide y `to` recibe lo que pasa. Vuelve cuando la pantalla se
/// cierra. Si no se puede hablar con el agente, devuelve lo que quedó sin mandar.
pub async fn relay(data: &Path, mut hello: Hello, from: &mut UnboundedReceiver<String>, to: &UnboundedSender<String>) -> Result<(), Vec<String>> {
    let mut open = Open::default();
    // Lo mandado que el agente todavía no confirmó.
    let mut waiting: VecDeque<String> = VecDeque::new();
    loop {
        hello.chats = open.chats.keys().cloned().collect();
        let Ok(mut link) = connect(data, &hello).await else { return Err(waiting.into()) };
        // Lo que estaba en curso se vuelve a mostrar desde el historial, antes de seguir con lo demás.
        for line in open.again() {
            if !waiting.contains(&line) {
                waiting.push_front(line);
            }
        }
        for line in &waiting {
            open.said(line);
            let _ = link.tx.send(line.clone());
        }
        let mut bye = false;
        loop {
            tokio::select! {
                line = from.recv() => match line {
                    Some(line) => {
                        open.said(&line);
                        waiting.push_back(line.clone());
                        let _ = link.tx.send(line);
                    }
                    None => {
                        // Que salga lo último antes de cortar.
                        drop(link.tx);
                        let _ = tokio::time::timeout(Duration::from_millis(500), async { while link.rx.recv().await.is_some() {} }).await;
                        return Ok(());
                    }
                },
                line = link.rx.recv() => match line {
                    Some(line) => {
                        let v = serde_json::from_str::<Value>(&line).unwrap_or_default();
                        match v["type"].as_str() {
                            Some("got") => {
                                waiting.pop_front();
                                continue;
                            }
                            Some("bye") => {
                                bye = true;
                                continue;
                            }
                            _ => {}
                        }
                        open.heard(&v);
                        if to.send(line).is_err() {
                            return Ok(());
                        }
                    }
                    None => break,
                },
            }
        }
        // Lo apagó el usuario: se vuelve a prender recién cuando haga falta.
        if bye {
            for (chat, c) in open.chats.iter_mut().filter(|(_, c)| c.1) {
                c.1 = false;
                let _ = to.send(json!({"type": "done", "chat": chat}).to_string());
            }
            if waiting.is_empty() {
                let Some(line) = from.recv().await else { return Ok(()) };
                waiting.push_back(line);
            }
        }
    }
}
