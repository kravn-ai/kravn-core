//! Reparte los pedidos del panel entre las conversaciones abiertas.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use kravn_protocol::{ASIDE, Attachment, Decision, Entry, Event, Mode, Open, Outcome, ProviderId, Request};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::providers::is_compact;
use crate::detect::{self, Env};
use crate::context;
use crate::history::{self, Log};
use crate::host::{Host, Inbox, Parent};
use crate::memory::{self, Record};
use crate::peers::{self, Card, Message, Peer};
use crate::rules::Reader;
use crate::snapshots::Store;
use crate::worktree::Copy;
use crate::providers::{antigravity::Antigravity, chat_only::ChatOnly, claude::Claude, codex::{Codex, Launch}, Events, Provider, Session, Turn};

pub struct Hub {
    env: Env,
    /// Motor abierto de Codex incluido con Kravn, para los modelos locales.
    engine: PathBuf,
    data: PathBuf,
    events: Events,
    chats: HashMap<String, Chat>,
    /// Inicios de sesión a medio hacer.
    logins: HashMap<ProviderId, (UnboundedSender<String>, tokio::task::JoinHandle<()>)>,
    /// Lo que se copió a `.kravn` al abrir, hasta que una conversación lo muestre.
    imported: Arc<Mutex<Vec<String>>>,
    /// Días sin uso para archivar una conversación. 0: nunca.
    pub archive_days: u64,
    /// Cada cuánto se mira si Ollama tiene modelos nuevos.
    pub look: Duration,
    looking: Option<tokio::task::JoinHandle<()>>,
}

struct Chat {
    tx: UnboundedSender<Request>,
    work: tokio::task::JoinHandle<()>,
}

impl Hub {
    pub fn new(env: Env, engine: PathBuf, data: PathBuf, events: Events) -> Self {
        Hub { env, engine, data, events, chats: HashMap::new(), logins: HashMap::new(), imported: Arc::default(), archive_days: 0, look: Duration::from_secs(5), looking: None }
    }

    /// Procesa una línea del panel. Una línea inválida no detiene el núcleo.
    pub fn handle_line(&mut self, line: &str) {
        match serde_json::from_str(line) {
            Ok(r) => self.handle(r),
            Err(e) => self.error(None, format!("Mensaje inválido: {e}")),
        }
    }

    pub fn handle(&mut self, r: Request) {
        match r {
            Request::ListModels { cwd } => {
                // Cada proveedor avisa cuando está listo: uno lento no demora al resto.
                let cwd = if cwd.is_empty() { self.env.home.clone() } else { PathBuf::from(cwd) };
                let (env, events, dir) = (self.env.clone(), self.events.clone(), cwd.clone());
                let (own, imported) = (self.data.join("commands"), self.imported.clone());
                tokio::task::spawn_blocking(move || {
                    imported.lock().unwrap().extend(crate::import::run(&env.home, &dir));
                    let mut commands = crate::skills::scan(&env.home, &dir);
                    // Al final: una skill del usuario con el mismo nombre gana.
                    commands.extend(crate::skills::built_in(&own));
                    events.send(Event::Skills { commands })
                });
                let (env, events, dir) = (self.env.clone(), self.events.clone(), cwd.clone());
                tokio::spawn(async move {
                    events.send(Event::Provider { status: detect::claude(&env, &dir).await })
                });
                let (env, events, dir) = (self.env.clone(), self.events.clone(), cwd.clone());
                tokio::spawn(async move {
                    events.send(Event::Provider { status: detect::codex(&env, &dir).await })
                });
                let (env, events, dir) = (self.env.clone(), self.events.clone(), cwd.clone());
                tokio::spawn(async move {
                    events.send(Event::Provider { status: detect::antigravity(&env, &dir).await })
                });
                let (env, events, engine, home) = (self.env.clone(), self.events.clone(), self.engine.clone(), self.data.join("engine"));
                let look = self.look;
                // Lo que se descarga, se borra o se apaga por fuera de Kravn aparece sin volver a abrirlo.
                let task = tokio::spawn(async move {
                    let mut seen = detect::ollama_has(&env.ollama_url).await;
                    loop {
                        if events.send(Event::Provider { status: detect::ollama(&env, &crate::place::now(&engine), &home, &cwd).await }).is_err() {
                            return;
                        }
                        loop {
                            tokio::select! {
                                _ = events.closed() => return,
                                _ = tokio::time::sleep(look) => {}
                            }
                            let now = detect::ollama_has(&env.ollama_url).await;
                            if now != seen {
                                seen = now;
                                break;
                            }
                        }
                    }
                });
                if let Some(old) = self.looking.replace(task) {
                    old.abort();
                }
            }
            Request::FindFiles { cwd, query } => {
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let paths = crate::files::find(cwd.as_ref(), &query);
                    let _ = events.send(Event::Files { query, paths });
                });
            }
            Request::Send { ref chat, .. } | Request::Stop { ref chat } if self.elsewhere(chat).is_some() => {
                if let Some(card) = self.elsewhere(chat) {
                    tokio::spawn(async move { peers::call(&card, peers::ORDER, &serde_json::json!(r)).await });
                }
            }
            Request::Send { ref chat, .. } => {
                let id = chat.clone();
                let tx = match self.chats.get(&id) {
                    Some(c) => c.tx.clone(),
                    None => self.open(id),
                };
                let _ = tx.send(r);
            }
            // Si ya está en marcha, acá o en otra ventana, no hay nada que anotar.
            Request::Ready { ref chat, .. } => {
                if !self.chats.contains_key(chat) && self.elsewhere(chat).is_none() {
                    let _ = self.open(chat.clone()).send(r);
                }
            }
            Request::SignIn { provider, console } => {
                let (tx, codes) = unbounded_channel();
                let work = tokio::spawn(crate::login::run(self.env.clone(), provider, console, self.events.clone(), codes));
                if let Some((_, old)) = self.logins.insert(provider, (tx, work)) {
                    old.abort();
                }
            }
            Request::SignInCode { provider, code } => {
                if let Some((tx, _)) = self.logins.get(&provider) {
                    let _ = tx.send(code);
                }
            }
            Request::CancelSignIn { provider } => {
                if let Some((_, work)) = self.logins.remove(&provider) {
                    work.abort();
                }
            }
            Request::Again { ref chat } | Request::Decide { ref chat, .. } | Request::Stop { ref chat } | Request::Mode { ref chat, .. } | Request::Answer { ref chat, .. } => {
                if let Some(c) = self.chats.get(chat) {
                    let _ = c.tx.send(r);
                }
            }
            Request::Restore { cwd, chat, before, after, paths, undo } => {
                let (env, data, events) = (self.env.clone(), self.data.clone(), self.events.clone());
                let tx = self.chats.get(&chat).map(|c| c.tx.clone());
                tokio::task::spawn_blocking(move || {
                    let store = match Store::open(&env, &data, &root_for(&env, &data, cwd.as_ref(), &chat), "view") {
                        Ok(s) => s,
                        Err(e) => return drop(events.send(Event::Error { chat: Some(chat), message: format!("{e:#}") })),
                    };
                    let (from, to) = if undo { (&after, &before) } else { (&before, &after) };
                    let (done, kept) = store.restore(from, to, &paths);
                    let event = Event::Restored { chat: chat.clone(), before, after, paths: done.clone(), undone: undo, kept };
                    if let Ok(path) = history::path(&data, cwd.as_ref(), &chat) {
                        Log::new(path, None).observe(&event);
                    }
                    let _ = events.send(event);
                    // Para que el modelo no crea que sus cambios siguen ahí.
                    if let Some(tx) = tx.filter(|_| !done.is_empty()) {
                        let _ = tx.send(Request::Restore { cwd, chat, before: String::new(), after: String::new(), paths: done, undo });
                    }
                });
            }
            Request::ShowChange { cwd, chat, before, path, id } => {
                let (env, data, events) = (self.env.clone(), self.data.clone(), self.events.clone());
                tokio::task::spawn_blocking(move || {
                    let root = root_for(&env, &data, cwd.as_ref(), &chat);
                    let read = Store::open(&env, &data, &root, "view").and_then(|s| s.read(&before, &path));
                    let _ = events.send(match read {
                        Ok(old) => Event::Diff { id, path: root.join(path).display().to_string(), before: old.map_or(String::new(), |o| String::from_utf8_lossy(&o.1).into_owned()) },
                        Err(e) => Event::Error { chat: Some(chat), message: format!("{e:#}") },
                    });
                });
            }
            Request::ListChats { cwd } => {
                let (events, data, days) = (self.events.clone(), self.data.clone(), self.archive_days);
                tokio::task::spawn_blocking(move || events.send(Event::Chats { chats: history::list(&data, cwd.as_ref(), days) }));
            }
            Request::ListSessions { cwd, chat } => {
                let (events, env, data) = (self.events.clone(), self.env.clone(), self.data.clone());
                let root = root_of(&env, cwd.as_ref());
                tokio::spawn(async move {
                    let all = peers::others(&data, &root, &chat);
                    let ours: Vec<String> = all.iter().cloned().chain(peers::live(&data, &chat)).filter_map(|c| c.session).collect();
                    let outside = peers::outside(&env, &root, &ours).await;
                    let sessions = all.into_iter().map(|c| Open { model: c.model_name(), chat: Some(c.chat), name: c.name, busy: c.busy, task: c.task })
                        .chain(outside.into_iter().map(|o| Open { chat: None, name: o.name, model: "Claude Code".into(), busy: o.busy, task: String::new() }));
                    let _ = events.send(Event::Sessions { sessions: sessions.collect() });
                });
            }
            Request::ListPlans => {
                for provider in [ProviderId::Claude, ProviderId::Codex, ProviderId::Antigravity, ProviderId::Ollama] {
                    let (events, env) = (self.events.clone(), self.env.clone());
                    tokio::spawn(async move {
                        if let Some(plan) = crate::plans::read(&env, provider).await {
                            let _ = events.send(Event::Plan { plan });
                        }
                    });
                }
            }
            Request::ListOutside { cwd } => {
                let (events, env, cwd) = (self.events.clone(), self.env.clone(), PathBuf::from(cwd));
                tokio::spawn(async move {
                    let root = memory::root(&env.home, &cwd).unwrap_or(cwd);
                    let open = peers::outside(&env, &root, &[]).await.into_iter().map(|s| s.id).collect::<Vec<_>>();
                    let work = tokio::task::spawn_blocking(move || crate::outside::list(&env.home, &root, &open));
                    let _ = events.send(Event::Outside { sessions: work.await.unwrap_or_default() });
                });
            }
            Request::Import { cwd, provider, id, new } => {
                let (events, env, data, cwd) = (self.events.clone(), self.env.clone(), self.data.clone(), PathBuf::from(cwd));
                tokio::task::spawn_blocking(move || {
                    let done = history::path(&data, &cwd, &new).and_then(|to| {
                        let root = memory::root(&env.home, &cwd).unwrap_or(cwd.clone());
                        let s = crate::outside::read(&env.home, &cwd, &root, provider, &id)?;
                        let session = s.resumable.then_some(id);
                        history::import(&to, if provider == ProviderId::Claude { "Claude Code" } else { "Codex" }, provider, session, s)
                    });
                    events.send(match done {
                        Ok(()) => Event::Imported { chat: new },
                        Err(e) => Event::Error { chat: None, message: format!("{e:#}") },
                    })
                });
            }
            Request::SearchChats { cwd, query } => {
                let (events, data) = (self.events.clone(), self.data.clone());
                tokio::task::spawn_blocking(move || {
                    let hits = history::search(&data, cwd.as_ref(), &query);
                    events.send(Event::Found { query, hits })
                });
            }
            Request::Aside { cwd, chat, id, provider, model, effort, text } => {
                if !id.starts_with(ASIDE) {
                    return self.error(Some(chat), "Identificador inválido");
                }
                let path = |c: &str| history::path(&self.data, cwd.as_ref(), c);
                // Lo que se responde aparte no vuelve a la conversación, y no cambia nada del proyecto.
                match path(&chat).and_then(|from| history::fork(&from, &path(&id)?)) {
                    Ok(()) => self.handle(Request::Send { chat: id, provider, model, mode: Mode::Plan, effort, ultracode: false, cwd, text, attachments: vec![], command: None, isolated: false, computer: false, site: None }),
                    Err(e) => self.error(Some(id), format!("{e:#}")),
                }
            }
            // En marcha: la muestra ella misma, para que no falte ni se repita nada de lo que sigue.
            Request::OpenChat { ref chat, .. } if self.chats.contains_key(chat) => {
                let _ = self.chats[chat].tx.send(r);
            }
            Request::OpenChat { cwd, chat } => {
                let (events, data, env) = (self.events.clone(), self.data.clone(), self.env.clone());
                let mut running = self.elsewhere(&chat).is_some_and(|c| c.busy);
                tokio::spawn(async move {
                    let mut shown = None;
                    loop {
                        let (d, e, c, w) = (data.clone(), env.clone(), chat.clone(), PathBuf::from(&cwd));
                        let read = tokio::task::spawn_blocking(move || {
                            let saved = history::path(&d, &w, &c).ok().and_then(|p| history::read(&p))?;
                            let isolated = Copy::of(&e, &d, &root_of(&e, &w), &c).is_some_and(|c| c.exists());
                            Some((saved, isolated))
                        });
                        // Puede haberse borrado: el panel queda con una conversación nueva.
                        let Ok(Some((saved, isolated))) = read.await else { return };
                        let title = saved.name().unwrap_or_default();
                        let Some((provider, model)) = saved.model else { return };
                        let now = (saved.entries.len(), running);
                        if shown != Some(now) {
                            shown = Some(now);
                            let _ = events.send(Event::History { chat: chat.clone(), provider, model, entries: saved.entries, title, running, isolated });
                        }
                        if !running {
                            return;
                        }
                        // Sigue en segundo plano desde antes de cerrar el editor: mostrar su avance.
                        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                        running = peers::live(&data, &chat).is_some_and(|c| c.busy);
                    }
                });
            }
            Request::EditChat { cwd, chat, title, group, archived } => {
                if let Err(e) = history::path(&self.data, cwd.as_ref(), &chat).and_then(|p| history::edit(&p, title, group, archived)) {
                    self.error(None, format!("{e:#}"));
                }
                self.handle(Request::ListChats { cwd });
            }
            Request::ForkChat { cwd, chat, new } => {
                let path = |c: &str| history::path(&self.data, cwd.as_ref(), c);
                match path(&chat).and_then(|from| history::fork(&from, &path(&new)?)) {
                    Ok(()) => self.handle(Request::OpenChat { cwd, chat: new }),
                    Err(e) => self.error(None, format!("{e:#}")),
                }
            }
            Request::Merge { ref cwd, ref chat, discard } => {
                if let Some(c) = self.chats.get(chat) {
                    let _ = c.tx.send(r);
                    return;
                }
                let copy = Copy::of(&self.env, &self.data, &root_of(&self.env, cwd.as_ref()), chat);
                let (events, chat, path) = (self.events.clone(), chat.clone(), history::path(&self.data, cwd.as_ref(), chat));
                tokio::task::spawn_blocking(move || {
                    let _ = events.send(match finish(copy, discard) {
                        Ok(()) => {
                            let _ = path.map(|p| history::forget_session(&p));
                            Event::Isolated { chat, on: false }
                        }
                        Err(e) => Event::Error { chat: Some(chat), message: format!("{e:#}") },
                    });
                });
            }
            Request::Detach => {
                for c in self.chats.values() {
                    let _ = c.tx.send(Request::Detach);
                }
            }
            Request::DeleteChat { cwd, chat } if self.elsewhere(&chat).is_some_and(|c| c.busy) => {
                self.error(None, "Esa conversación está trabajando. Detenela o esperá a que termine para borrarla.".to_string());
                self.handle(Request::ListChats { cwd });
            }
            Request::DeleteChat { cwd, chat } => {
                if let Err(e) = history::path(&self.data, cwd.as_ref(), &chat).and_then(|p| history::delete(&p)) {
                    self.error(None, format!("{e:#}"));
                }
                self.handle(Request::ListChats { cwd });
            }
            Request::Close { ref chat } => {
                if let Some(c) = self.chats.remove(chat) {
                    let _ = c.tx.send(r);
                }
            }
        }
    }

    fn open(&mut self, chat: String) -> UnboundedSender<Request> {
        let (tx, rx) = unbounded_channel();
        let factory = Factory { env: self.env.clone(), engine: self.engine.clone(), data: self.data.clone() };
        let work = tokio::spawn(run_chat(factory, self.events.clone(), self.imported.clone(), rx));
        self.chats.insert(chat, Chat { tx: tx.clone(), work });
        tx
    }

    /// La conversación sigue en segundo plano en el núcleo de una ventana que se cerró.
    fn elsewhere(&self, chat: &str) -> Option<Card> {
        if self.chats.contains_key(chat) { None } else { peers::live(&self.data, chat) }
    }

    /// Espera a que termine lo que quedó en curso al cerrar el editor.
    pub async fn finish(mut self) {
        self.handle(Request::Detach);
        self.looking.iter().for_each(|t| t.abort());
        for (_, c) in self.chats {
            let _ = c.work.await;
        }
    }

    fn error(&self, chat: Option<String>, message: impl Into<String>) {
        let _ = self.events.send(Event::Error { chat, message: message.into() });
    }
}

#[derive(Clone)]
pub(crate) struct Factory {
    pub env: Env,
    engine: PathBuf,
    pub data: PathBuf,
}

/// Quién va a leer el contexto.
pub(crate) fn reader(p: &Provider, provider: ProviderId) -> Reader {
    match p {
        Provider::Claude(_) => Reader::Claude,
        Provider::Codex(_) if provider == ProviderId::Codex => Reader::Codex,
        Provider::Codex(_) => Reader::Engine,
        Provider::Antigravity(_) => Reader::Antigravity,
        Provider::ChatOnly(_) => Reader::Chat,
    }
}

impl Factory {
    #[cfg(test)]
    pub fn new(env: Env, engine: PathBuf, data: PathBuf) -> Self {
        Factory { env, engine, data }
    }

    /// Después de una descarga, el modelo nuevo aparece en el menú.
    pub fn refresh_ollama(&self, cwd: &std::path::Path, events: &Events) {
        let (f, cwd, events) = (self.clone(), cwd.to_path_buf(), events.clone());
        tokio::spawn(async move { events.send(Event::Provider { status: detect::ollama(&f.env, &crate::place::now(&f.engine), &f.data.join("engine"), &cwd).await }) });
    }

    pub async fn create(&self, provider: ProviderId, model: &str, events: Events, session: Session) -> Result<Provider> {
        Ok(match provider {
            ProviderId::Claude => {
                let bin = detect::find_claude(&self.env).context("Claude Code no está instalado")?;
                Provider::Claude(Claude::new(bin, self.env.home.clone(), events, session))
            }
            ProviderId::Codex => {
                let bin = detect::find_codex(&self.env).context("Codex no está instalado")?;
                let launch = Launch { bin, args: vec!["app-server".into()], codex_home: None, model_provider: None };
                Provider::Codex(Codex::new(launch, events, session))
            }
            ProviderId::Antigravity => {
                let bin = detect::find_antigravity(&self.env).context("Antigravity CLI no está instalado")?;
                Provider::Antigravity(Box::new(Antigravity::new(bin, self.env.home.clone(), events, session)))
            }
            ProviderId::Ollama if !detect::ollama_has_tools(&self.env.ollama_url, model).await? => {
                Provider::ChatOnly(ChatOnly::new(self.env.ollama_url.clone(), events))
            }
            ProviderId::Ollama => {
                let launch = Launch {
                    bin: crate::place::now(&self.engine),
                    args: vec![],
                    codex_home: Some(self.data.join("engine")),
                    model_provider: Some("ollama".into()),
                };
                Provider::Codex(Codex::new(launch, events, session))
            }
        })
    }
}

fn finish(copy: Option<Copy>, discard: bool) -> Result<()> {
    let copy = copy.filter(Copy::exists).context("Esta conversación no tiene una copia separada")?;
    if discard { copy.discard() } else { copy.bring_back() }
}

fn root_of(env: &Env, cwd: &std::path::Path) -> PathBuf {
    memory::root(&env.home, cwd).unwrap_or(cwd.into())
}

/// Donde trabaja una conversación: el proyecto o su copia separada.
fn root_for(env: &Env, data: &std::path::Path, cwd: &std::path::Path, chat: &str) -> PathBuf {
    let root = root_of(env, cwd);
    Copy::of(env, data, &root, chat).filter(Copy::exists).map_or(root, |c| c.dir)
}

/// La copia que se hizo al empezar un pedido.
struct Snap {
    store: Arc<Store>,
    before: String,
    start: u64,
}

impl Snap {
    /// Lo que cambió desde entonces, sin lo que se sabe que hizo otra conversación.
    fn changes(self, chat: String, me: Option<Card>, others: &[Card]) -> Option<Event> {
        let after = self.store.take().ok()?;
        let mut files = self.store.changes(&self.before, &after).ok()?;
        let touched = |c: &Card, f: &str| c.files.get(f).is_some_and(|at| *at >= self.start);
        files.retain(|f| me.as_ref().is_some_and(|c| touched(c, &f.path)) || !others.iter().any(|c| touched(c, &f.path)));
        (!files.is_empty()).then_some(Event::Changes { chat, before: self.before, after, files })
    }
}

/// Claude Code borra las conversaciones viejas: retomar una que no está daría un error.
fn claude_has(home: &std::path::Path, session: &str) -> bool {
    crate::skills::entries(&home.join(".claude/projects")).iter().any(|p| p.join(format!("{session}.jsonl")).is_file())
}

/// Lo que le llega a una conversación sin pasar por el panel.
enum Inner {
    /// Terminó una respuesta.
    Idle,
    /// Otra conversación cambió hace poco el mismo archivo.
    Clash(Card, String),
    /// Un permiso o una pregunta que nadie puede contestar.
    Refuse(Event),
}

/// Deja pasar los eventos hacia el panel, los guarda en el historial y, al terminar cada pedido, lo anota en la bitácora.
fn recorded(out: Events, record: Arc<Mutex<Option<Record>>>, log: Arc<Mutex<Log>>, session: Session, peer: Arc<Peer>, data: PathBuf, inner: UnboundedSender<Inner>, snap: Arc<Mutex<Option<Snap>>>) -> Events {
    let (tx, mut rx) = unbounded_channel();
    tokio::spawn(async move {
        // Avisos ya dados en este pedido.
        let mut warned = HashSet::new();
        // Cuándo empezó cada comando de terminal.
        let mut commands = HashMap::new();
        // Un error seguido de más trabajo no es el final.
        let mut failed = false;
        // Faltaba iniciar sesión: el pedido se va a repetir.
        let mut waiting = false;
        // Acciones que empezaron y no terminaron: todavía no están en el historial.
        let mut doing: Vec<Event> = vec![];
        while let Some(mut e) = rx.recv().await {
            if let Event::History { entries, title, running, .. } = &mut e {
                let whole = log.lock().unwrap().whole().unwrap_or_default();
                *title = whole.name().unwrap_or_default();
                *entries = whole.entries;
                entries.extend(doing.iter().map(|e| Entry::Event { event: e.clone() }));
                *running = peer.busy();
                let _ = out.send(e);
                continue;
            }
            match &e {
                Event::Tool { id, done, .. } => {
                    doing.retain(|d| !matches!(d, Event::Tool { id: old, .. } if old == id));
                    if !done {
                        doing.push(e.clone());
                    }
                }
                Event::Done { .. } => doing.clear(),
                _ => {}
            }
            // Cada agente y cada mensaje ya tiene su propia línea en el panel.
            if matches!(&e, Event::Tool { title, .. } if title.contains(crate::host::SERVER)) {
                if let Some(r) = record.lock().unwrap().as_mut() {
                    r.observe(&e);
                }
                continue;
            }
            if let Event::Done { chat } = &e {
                let taken = snap.lock().unwrap().take();
                if let Some(s) = taken {
                    let (me, chat) = (peer.card(), chat.clone());
                    let others = me.as_ref().map_or(vec![], |me| peers::others(&data, &me.root, &me.chat));
                    if let Ok(Some(changes)) = tokio::task::spawn_blocking(move || s.changes(chat, me, &others)).await {
                        log.lock().unwrap().observe(&changes);
                        let _ = out.send(changes);
                    }
                }
            }
            {
                let mut log = log.lock().unwrap();
                let id = session.lock().unwrap().clone();
                peer.session(id.clone());
                log.session(id);
                log.observe(&e);
            }
            // A Claude también le pueden escribir sus otras sesiones, sin pasar por Kravn.
            let started = match &e {
                Event::Text { chat, delta } | Event::Thinking { chat, delta } if !delta.trim().is_empty() => Some(chat),
                Event::Tool { chat, id, done: false, .. } if !id.starts_with("agent-") => Some(chat),
                _ => None,
            };
            if let Some(chat) = started.filter(|_| !peer.set_busy(true)) {
                let _ = out.send(Event::Started { chat: chat.clone() });
            }
            if let Event::Tool { id, title, done: false, .. } = &e {
                if matches!(title.as_str(), "Comando" | "Ejecutar comando") {
                    commands.entry(id.clone()).or_insert_with(peers::now);
                }
            }
            if let (Event::Tool { id, title, detail, done: true, ok, .. }, Some(me)) = (&e, peer.card()) {
                let mut files = if *ok { memory::changed(&me.root, title, detail) } else { vec![] };
                let ran = commands.remove(id);
                if ran.is_some() || !files.is_empty() {
                    let others = peers::others(&data, &me.root, &me.chat);
                    if let Some(start) = ran {
                        let (root, others) = (me.root.clone(), others.clone());
                        files.extend(tokio::task::spawn_blocking(move || peers::by_command(&root, start, &others)).await.unwrap_or_default());
                    }
                    peer.touched(&files);
                    for (other, file) in peers::clashes(&others, &files) {
                        if warned.insert((other.chat.clone(), file.clone())) {
                            let _ = inner.send(Inner::Clash(other, file));
                        }
                    }
                }
            }
            match &e {
                Event::Error { .. } => failed = true,
                Event::SignedOut { .. } => waiting = true,
                Event::Text { delta, .. } if !delta.trim().is_empty() => failed = false,
                Event::Tool { .. } => failed = false,
                _ => {}
            }
            let done = matches!(e, Event::Done { .. });
            if let Event::Done { chat } = &e {
                let (failed, waiting) = (std::mem::take(&mut failed), std::mem::take(&mut waiting));
                if peer.busy() && !waiting && !chat.starts_with(ASIDE) {
                    // Al frenarlo, algunos programas avisan con un error.
                    let outcome = if peer.stopped.load(SeqCst) { Outcome::Stopped } else if failed { Outcome::Failed } else { Outcome::Completed };
                    let ended = Event::Ended { chat: chat.clone(), outcome, seconds: peer.elapsed() };
                    log.lock().unwrap().observe(&ended);
                    let _ = out.send(ended);
                }
                warned.clear();
                commands.clear();
                peer.set_busy(false);
                if let Some(r) = record.lock().unwrap().take() {
                    let _ = r.save();
                }
            } else if let Some(r) = record.lock().unwrap().as_mut() {
                r.observe(&e);
            }
            if matches!(&e, Event::Permission { chat, .. } | Event::Question { chat, .. } if peer.alone.load(SeqCst) || chat.starts_with(ASIDE)) {
                let _ = inner.send(Inner::Refuse(e));
                continue;
            }
            // Sin panel se sigue igual: puede estar terminando en segundo plano.
            let _ = out.send(e);
            if done {
                let _ = inner.send(Inner::Idle);
            }
        }
        log.lock().unwrap().flush();
    });
    tx
}

/// Los permisos que elige el usuario valen desde ese momento: para la respuesta en curso, los agentes y lo que espera turno.
#[allow(clippy::too_many_arguments)]
fn change_mode(chat: &str, new: Mode, last: &mut Option<Request>, queued: &mut VecDeque<Request>, host: Option<&Host>, current: &mut Option<(String, Provider)>, busy: bool, events: &Events) {
    for r in last.iter_mut().chain(queued) {
        if let Request::Send { mode, .. } = r {
            *mode = new;
        }
    }
    let mut settled = host.map_or(vec![], |h| h.set_mode(new));
    if let Some((_, p)) = current.as_mut().filter(|_| busy) {
        let changed = p.set_mode(new);
        settled.extend(changed.settled);
        if !changed.applied {
            let _ = events.send(crate::providers::late(chat));
        }
    }
    for id in settled {
        let _ = events.send(Event::Settled { chat: chat.into(), id });
    }
}

/// Cada conversación corre por separado: una lenta no frena a las demás.
async fn run_chat(factory: Factory, events: Events, imported: Arc<Mutex<Vec<String>>>, mut rx: UnboundedReceiver<Request>) {
    let record = Arc::new(Mutex::new(None::<Record>));
    let log = Arc::new(Mutex::new(Log::default()));
    let session = Session::default();
    let peer = Arc::new(Peer::default());
    let snap = Arc::new(Mutex::new(None));
    let (inner, mut notes) = unbounded_channel();
    let (inbox, mut messages) = unbounded_channel::<Inbox>();
    let events = recorded(events, record.clone(), log.clone(), session.clone(), peer.clone(), factory.data.clone(), inner, snap.clone());
    let mut store: Option<Arc<Store>> = None;
    // El último pedido, para seguir con el mismo modelo y permisos cuando escribe otra conversación.
    let mut last: Option<Request> = None;
    let mut held: Vec<Message> = vec![];
    let mut queued: VecDeque<Request> = VecDeque::new();
    let mut opened = false;
    let mut apart = false;
    let mut host: Option<Arc<Host>> = None;
    let mut current: Option<(String, Provider)> = None;
    // De qué proveedor es `current`.
    let mut with: Option<ProviderId> = None;
    // Lo cargado se muestra una vez por conversación.
    let mut shown = false;
    // Las sesiones abiertas de las que ya se le avisó.
    let mut told = HashSet::new();
    loop {
        let (mut woken, mut again) = (false, false);
        let r = tokio::select! {
            r = rx.recv() => match r {
                Some(r) => Some(r),
                None => break,
            },
            Some(m) = messages.recv() => match m {
                Inbox::Order(r) => Some(r),
                Inbox::Message(m) => {
                if let (false, Some(Request::Send { chat, .. })) = (m.quiet, &last) {
                    let _ = events.send(Event::Message { chat: chat.clone(), from: m.from.clone(), model: m.model.clone(), text: m.text.clone() });
                }
                let read = match &mut current {
                    Some((_, p)) if peer.busy() => p.steer(&m.for_model()).await,
                    _ => false,
                };
                if !read {
                    held.push(m);
                }
                None
                }
            },
            Some(n) = notes.recv() => {
                let id = match &n {
                    Inner::Refuse(Event::Permission { id, .. }) => Some((id, false)),
                    Inner::Refuse(Event::Question { id, .. }) => Some((id, true)),
                    _ => None,
                };
                match (id, &mut current) {
                    (Some((id, true)), p) => {
                        let rest = host.as_ref().map_or(Err(None), |h| h.answer(id, None));
                        if let (Err(_), Some((_, p))) = (rest, p) {
                            let _ = p.answer(id, None);
                        }
                    }
                    (Some((id, false)), Some((_, p))) if !host.as_ref().is_some_and(|h| h.decide(id, Decision::Deny)) => drop(p.decide(id, Decision::Deny)),
                    _ => {}
                }
                if let (Inner::Clash(other, file), Some(Request::Send { chat, .. }), Some(me)) = (n, &last, peer.card()) {
                    let who = |c: &Card| format!("«{}» [{}]", c.name, c.short());
                    let note = |c: &Card| Message { from: String::new(), short: String::new(), model: String::new(), quiet: true, mode: None, text: format!("La sesión {} también cambió hace poco `{file}`. Volvé a leerlo antes de seguir, conservá lo que hizo y, si se pisan, coordinen con {}.", who(c), peers::SEND) };
                    let _ = events.send(Event::Tool { chat: chat.clone(), id: format!("clash-{file}-{}", other.short()), title: format!("Aviso: «{}» también cambió {file}", other.name), detail: "Kravn les avisó a las dos sesiones.".into(), done: true, ok: true, about: String::new(), output: String::new() });
                    let _ = peers::deliver(&other, &note(&me)).await;
                    let own = note(&other);
                    let read = match &mut current {
                        Some((_, p)) => p.steer(&own.for_model()).await,
                        None => false,
                    };
                    if !read {
                        held.push(own);
                    }
                }
                None
            }
        };
        // Libre: primero lo que pidió el usuario, después lo que escribieron las otras sesiones.
        let r = match r {
            Some(Request::Detach) => {
                peer.alone.store(true, SeqCst);
                peer.wakes.store(peers::MAX_WAKES, SeqCst);
                if !peer.busy() {
                    break;
                }
                // Los permisos que esperaban respuesta ya no la van a tener.
                if let Some(h) = &host {
                    h.refuse();
                }
                if let Some((_, p)) = &mut current {
                    p.deny_all();
                }
                continue;
            }
            Some(r @ Request::Send { .. }) if peer.busy() => {
                let Request::Send { chat, provider, model, mode, cwd, text, attachments, command, computer, site, .. } = &r else { continue };
                if !matches!(&last, Some(Request::Send { mode: m, .. }) if m == mode) {
                    change_mode(chat, *mode, &mut last, &mut queued, host.as_deref(), &mut current, true, &events);
                }
                let same = matches!(&last, Some(Request::Send { provider: p, model: m, computer: c, .. }) if (p, m, c) == (provider, model, computer));
                // Donde no hay terminal, los archivos van adentro del pedido: entran con el turno siguiente.
                let sealed = |a: &[Attachment]| !a.is_empty() && *provider != ProviderId::Claude && crate::guard::sealed(cwd.as_ref());
                let plain = same && command.is_none() && !attachments.iter().any(|a| matches!(a, Attachment::Image { .. })) && !sealed(attachments);
                let read = match &mut current {
                    Some((_, p)) if plain => p.steer(&crate::attach::on_site(crate::attach::with_files(&crate::attach::spoken(text, attachments), attachments), site.as_deref())).await,
                    _ => false,
                };
                if read {
                    peer.wakes.store(0, SeqCst);
                    log.lock().unwrap().user(*provider, model, text, attachments);
                } else {
                    queued.push_back(r);
                }
                continue;
            }
            Some(Request::Again { chat }) => {
                let Some(r) = last.clone().filter(|_| !peer.busy()) else { continue };
                again = true;
                let _ = events.send(Event::Started { chat });
                r
            }
            Some(r) => r,
            None if peer.busy() => continue,
            None if peer.alone.load(SeqCst) && queued.is_empty() => break,
            None => match queued.pop_front() {
                Some(r) => {
                    if let Request::Send { chat, .. } = &r {
                        let _ = events.send(Event::Started { chat: chat.clone() });
                    }
                    r
                }
                None => {
                    let Some(Request::Send { chat, provider, model, mode, cwd, effort, ultracode, isolated, computer, site, .. }) = last.clone() else { continue };
                    if held.iter().all(|m| m.quiet) || peer.wakes.load(SeqCst) >= peers::MAX_WAKES {
                        continue;
                    }
                    peer.wakes.fetch_add(1, SeqCst);
                    woken = true;
                    let _ = events.send(Event::Started { chat: chat.clone() });
                    let mode = peers::strictest(mode, held.iter().filter_map(|m| m.mode));
                    Request::Send { chat, provider, model, mode, cwd, effort, ultracode, isolated, computer, site, text: String::new(), attachments: vec![], command: None }
                }
            },
        };
        if let Request::Send { .. } = &r {
            peer.set_busy(true);
            if !woken {
                peer.wakes.store(0, SeqCst);
                last = Some(r.clone());
            }
        }
        match r {
            Request::Send { chat, provider, model, mode, cwd, text, effort, ultracode, attachments, command, isolated, computer, site } => {
                let cwd = PathBuf::from(cwd);
                let root = memory::root(&factory.env.home, &cwd);
                let top = root.clone().unwrap_or(cwd.clone());
                let result = async {
                    let file = history::path(&factory.data, &cwd, &chat)?;
                    let switched = with.is_some_and(|p| p != provider);
                    // Sin sesión, el programa no tiene nada de lo hablado: por ejemplo, si falló el primer pedido.
                    let lost = switched || session.lock().unwrap().is_none();
                    let saved = if current.is_none() || lost || provider == ProviderId::Ollama { history::read(&file) } else { None };
                    // La sesión guardada es del último proveedor: otro no la puede retomar, y sigue con el texto.
                    let moved = switched || saved.as_ref().and_then(|s| s.model.as_ref()).is_some_and(|(p, _)| *p != provider);
                    if !opened {
                        opened = true;
                        let id = saved.as_ref().and_then(|s| s.session.clone()).filter(|_| !moved);
                        shown = saved.is_some();
                        *session.lock().unwrap() = id.clone().filter(|id| provider != ProviderId::Claude || claude_has(&factory.env.home, id));
                        *log.lock().unwrap() = Log::new(file.clone(), id);
                    }
                    let news = held.drain(..).map(|m| (m.for_model(), format!("Mensaje de «{}»: {}", m.from, m.text))).collect::<Vec<_>>();
                    let asked = if woken { news.iter().map(|n| n.1.as_str()).collect::<Vec<_>>().join("\n") } else { crate::attach::named(&text, &attachments) };
                    let news = news.into_iter().map(|n| n.0).collect::<Vec<_>>().join("\n\n");
                    if !woken && !again {
                        log.lock().unwrap().user(provider, &model, &text, &attachments);
                    }
                    let text = crate::attach::spoken(&text, &attachments);
                    let aside = chat.starts_with(ASIDE);
                    if let Some(root) = root.as_ref().filter(|_| !aside && !is_compact(&text)) {
                        *record.lock().unwrap() = Some(Record::new(root.clone(), format!("{provider:?} {model}"), asked.clone()));
                    }
                    let copy = {
                        let (env, data, top, chat) = (factory.env.clone(), factory.data.clone(), top.clone(), chat.clone());
                        tokio::task::spawn_blocking(move || match Copy::of(&env, &data, &top, &chat) {
                            Some(c) if c.exists() => Ok(Some(c)),
                            Some(c) if isolated => c.create().map(|()| Some(c)),
                            None if isolated => anyhow::bail!("Para trabajar en una copia separada hace falta git"),
                            _ => Ok(None),
                        }).await??
                    };
                    if copy.is_some() && !apart {
                        apart = true;
                        let _ = events.send(Event::Isolated { chat: chat.clone(), on: true });
                    }
                    let place = copy.as_ref().map_or(cwd.clone(), |c| c.dir.join(cwd.strip_prefix(&top).unwrap_or("".as_ref())));
                    let attachments = attachments.into_iter().map(|a| match (&copy, a) {
                        (Some(c), Attachment::File { path, from, to, open }) => Attachment::File { path: c.inside(path.as_ref()).map_or(path, |p| p.display().to_string()), from, to, open },
                        (_, a) => a,
                    }).collect();
                    // El motor pone la skill después del pedido y un modelo local chico contesta a la skill:
                    // para esos, Kravn arma el mensaje con el pedido al final.
                    let local = provider == ProviderId::Ollama;
                    let (text, command) = match command {
                        Some(c) if c.inject || (local && c.path.is_some()) => (crate::skills::expand(&c, &text, provider == ProviderId::Claude)?, None),
                        c => (text, c),
                    };
                    let text = match (news.is_empty(), woken) {
                        (true, _) => text,
                        (_, true) => news,
                        _ => format!("{news}\n\nPedido del usuario:\n{text}"),
                    };
                    let fork = saved.as_ref().and_then(|s| s.fork.clone()).filter(|id| !moved && (provider != ProviderId::Claude || claude_has(&factory.env.home, id)));
                    let first = saved.as_ref().and_then(|s| s.name());
                    // En Ollama, "solo chat" y "con herramientas" usan conectores distintos.
                    let reuse = !switched && current.as_ref().is_some_and(|(m, _)| *m == model || provider != ProviderId::Ollama);
                    let mut past = None;
                    if !reuse || lost {
                        let whole = file.with_extension("md");
                        past = saved.and_then(|s| history::transcript(&s.entries, if local { 12_000 } else { 60_000 }));
                        // De una sesión traída y muy larga acá entra solo el final.
                        if let Some(p) = past.as_mut().filter(|_| whole.is_file()) {
                            p.insert_str(0, &format!("Esto es lo último que se habló. La charla completa está en `{}`: consultala si te falta algo.\n", whole.display()));
                        }
                    }
                    if !reuse {
                        let next = factory.create(provider, &model, events.clone(), session.clone()).await?;
                        // Un modelo de solo chat no sigue la sesión del motor, ni al revés.
                        if switched || current.as_ref().is_some_and(|(_, p)| matches!(p, Provider::ChatOnly(_)) || matches!(next, Provider::ChatOnly(_))) {
                            *session.lock().unwrap() = None;
                        }
                        current = Some((model.clone(), next));
                        with = Some(provider);
                    }
                    let (_, p) = current.as_mut().context("sin proveedor")?;
                    let reader = reader(p, provider);
                    let (home, dir, name) = (factory.env.home.clone(), cwd.clone(), model.clone());
                    let build = tokio::task::spawn_blocking(move || context::build(&home, &dir, provider, &name, reader));
                    let taken = async {
                        if reader == Reader::Chat || aside {
                            return None;
                        }
                        let (env, data, dir, chat, old) = (factory.env.clone(), factory.data.clone(), copy.as_ref().map_or(top.clone(), |c| c.dir.clone()), chat.clone(), store.clone());
                        let work = tokio::task::spawn_blocking(move || {
                            let start = peers::now();
                            let store = match old {
                                Some(s) => s,
                                None => Arc::new(Store::open(&env, &data, &dir, &chat)?),
                            };
                            anyhow::Ok(Snap { before: store.take()?, store, start })
                        });
                        // En un proyecto enorme no vale la pena esperar: ese pedido no se podrá deshacer.
                        tokio::time::timeout(std::time::Duration::from_secs(20), work).await.ok()?.ok()?.ok()
                    };
                    let (context, taken) = tokio::join!(build, taken);
                    let mut context = context?;
                    if let Some(c) = taken {
                        store = Some(c.store.clone());
                        *snap.lock().unwrap() = Some(c);
                    }
                    if let Some((title, mut detail)) = context.summary.take().filter(|_| !shown && !aside) {
                        let copied = std::mem::take(&mut *imported.lock().unwrap());
                        if !copied.is_empty() {
                            detail.push_str(&format!("\n\nCopiado o actualizado en .kravn\n{}", copied.join("\n")));
                        }
                        let _ = events.send(Event::Tool { chat: chat.clone(), id: "context".into(), title, detail, done: true, ok: true, about: String::new(), output: String::new() });
                        shown = true;
                    }
                    if reader != Reader::Chat {
                        let parent = Parent { provider, model: model.clone(), mode, cwd: place.clone(), project: cwd.clone(), agents: context.agents.own.clone() };
                        let host = match &host {
                            Some(h) => {
                                h.update(parent);
                                h
                            }
                            None => host.insert(Host::start(factory.clone(), chat.clone(), events.clone(), record.clone(), parent, peer.clone(), inbox.clone())?),
                        };
                        context.delegate(&crate::place::program()?, &host.socket(), if aside { None } else { Some(reader) });
                        // Planificando no se toca nada.
                        if computer && !aside && mode != Mode::Plan {
                            context.use_computer(&crate::place::program()?, &factory.data, &host.socket());
                        }
                        if !peer.is_open() && !aside {
                            let id = session.lock().unwrap().clone();
                            peer.open(&factory.data, Card {
                                chat: chat.clone(), name: peers::title(first.as_deref().unwrap_or(&asked)), provider, model: model.clone(), root: top.clone(), socket: host.socket(),
                                started: peers::now(), busy: true, task: String::new(), session: id, files: Default::default(),
                            });
                        }
                        peer.update(|c| (c.provider, c.model, c.task) = (provider, model.clone(), peers::task(&asked)));
                    }
                    if let Some(c) = &copy {
                        context.text.push_str(&format!("\n# Copia separada\n\nTrabajás en una copia del proyecto, `{}`, para no pisar a otras sesiones. Editá solo ahí, nunca en `{}`: el usuario lleva tus cambios al proyecto cuando quiera. No hagas commit salvo que te lo pida.\n", c.dir.display(), top.display()));
                    }
                    let mut text = if woken { text } else { crate::attach::on_site(text, site.as_deref()) };
                    // Al final, y no con un comando: el programa lo reconoce por cómo empieza. Un modelo local chico contesta al aviso.
                    if reader != Reader::Chat && !local && !woken && !aside && command.is_none() && !text.starts_with('/') {
                        let all = peers::others(&factory.data, &top, &chat);
                        let now: HashSet<String> = all.iter().map(|c| c.chat.clone()).collect();
                        if !all.is_empty() && now != told {
                            text.push_str(&format!("\n\n{}", peers::around(&all)));
                        }
                        told = now;
                    }
                    p.send(Turn { chat: chat.clone(), model, mode, cwd: place, text, effort, ultracode, attachments, command, context, past, fork, tools: None, guard: host.as_ref().map(|h| h.guard()) }).await
                }
                .await;
                if let Err(e) = result {
                    let _ = events.send(Event::Error { chat: Some(chat.clone()), message: format!("{e:#}") });
                    let _ = events.send(Event::Done { chat });
                }
            }
            Request::Ready { chat, provider, model, mode, effort, cwd, title } => {
                let dir = PathBuf::from(&cwd);
                let Some((file, saved)) = history::path(&factory.data, &dir, &chat).ok().and_then(|f| history::read(&f).map(|s| (f, s))).filter(|_| last.is_none()) else { continue };
                let root = root_of(&factory.env, &dir);
                apart = Copy::of(&factory.env, &factory.data, &root, &chat).is_some_and(|c| c.exists());
                let same = saved.model.as_ref().is_some_and(|(p, _)| *p == provider);
                let id = saved.session.clone().filter(|id| same && (provider != ProviderId::Claude || claude_has(&factory.env.home, id)));
                *session.lock().unwrap() = id.clone();
                *log.lock().unwrap() = Log::new(file, id.clone());
                last = Some(Request::Send { chat: chat.clone(), provider, model: model.clone(), mode, cwd, effort, ultracode: false, isolated: false, computer: false, site: None, text: String::new(), attachments: vec![], command: None });
                // Un chat sin herramientas o sin proyecto no tiene con quién repartirse nada.
                let tools = match provider {
                    ProviderId::Ollama => tokio::time::timeout(std::time::Duration::from_secs(3), detect::ollama_has_tools(&factory.env.ollama_url, &model)).await.is_ok_and(|r| r.unwrap_or(false)),
                    _ => true,
                };
                if !tools || crate::guard::sealed(&dir) {
                    continue;
                }
                let parent = Parent { provider, model: model.clone(), mode, cwd: dir.clone(), project: dir, agents: vec![] };
                // El programa del modelo no se abre hasta que alguien le escriba.
                let Ok(h) = Host::start(factory.clone(), chat.clone(), events.clone(), record.clone(), parent, peer.clone(), inbox.clone()) else { continue };
                let asked = saved.entries.iter().rev().find_map(|e| if let Entry::User { text, .. } = e { Some(peers::task(text)) } else { None });
                let name = saved.name().filter(|_| title.trim().is_empty()).unwrap_or(title);
                peer.open(&factory.data, Card { chat, name: peers::title(&name), provider, model, root, socket: h.socket(), started: peers::now(), busy: false, task: asked.unwrap_or_default(), session: id, files: Default::default() });
                host = Some(h);
            }
            Request::OpenChat { chat, .. } => {
                if let Some(Request::Send { provider, model, .. }) = &last {
                    let _ = events.send(Event::History { chat, provider: *provider, model: model.clone(), entries: vec![], title: String::new(), running: false, isolated: apart });
                }
            }
            Request::Decide { permission, decision, .. } => {
                if host.as_ref().is_some_and(|h| h.decide(&permission, decision)) {
                    continue;
                }
                if let Some((_, p)) = &mut current {
                    let _ = p.decide(&permission, decision);
                }
            }
            Request::Mode { chat, mode } => change_mode(&chat, mode, &mut last, &mut queued, host.as_deref(), &mut current, peer.busy(), &events),
            Request::Answer { chat, question, answers } => {
                let detail = match &answers {
                    Some(a) => a.iter().map(|a| a.join(", ")).collect::<Vec<_>>().join("\n"),
                    None => "Sin contestar".into(),
                };
                let _ = events.send(Event::Tool { chat, id: format!("answer-{question}"), title: "Tu respuesta".into(), detail, done: true, ok: true, about: String::new(), output: String::new() });
                let rest = match &host {
                    Some(h) => h.answer(&question, answers),
                    None => Err(answers),
                };
                if let (Err(answers), Some((_, p))) = (rest, &mut current) {
                    let _ = p.answer(&question, answers.as_deref());
                }
            }
            Request::Merge { cwd, chat, discard } => {
                if peer.busy() {
                    let _ = events.send(Event::Error { chat: Some(chat), message: "Esperá a que termine para cerrar la copia separada".into() });
                    continue;
                }
                let copy = Copy::of(&factory.env, &factory.data, &root_of(&factory.env, cwd.as_ref()), &chat);
                match tokio::task::spawn_blocking(move || finish(copy, discard)).await {
                    Ok(Ok(())) => {
                        // Trabajaba en una carpeta que ya no existe: se abre de nuevo en el proyecto con lo hablado.
                        (current, with, store, apart) = (None, None, None, false);
                        *session.lock().unwrap() = None;
                        if let Some(Request::Send { isolated, .. }) = &mut last {
                            *isolated = false;
                        }
                        let what = if discard { "descartó los cambios de la copia separada" } else { "llevó al proyecto los cambios de la copia separada" };
                        held.push(Message { from: String::new(), short: String::new(), model: String::new(), quiet: true, mode: None, text: format!("El usuario {what}, que ya no existe. Desde ahora trabajás en `{cwd}`.") });
                        let _ = history::path(&factory.data, cwd.as_ref(), &chat).map(|p| history::forget_session(&p));
                        let _ = events.send(Event::Isolated { chat, on: false });
                    }
                    e => {
                        let message = e.map_or_else(|e| e.to_string(), |r| r.err().map_or(String::new(), |e| format!("{e:#}")));
                        let _ = events.send(Event::Error { chat: Some(chat), message });
                    }
                }
            }
            Request::Restore { paths, undo, .. } => {
                let what = if undo { "deshizo" } else { "volvió a aplicar" };
                held.push(Message { from: String::new(), short: String::new(), model: String::new(), quiet: true, mode: None, text: format!("El usuario {what} desde Kravn tus cambios en: {}. Volvé a leer esos archivos antes de editarlos.", paths.join(", ")) });
            }
            Request::Stop { .. } => {
                // El usuario la frenó: las otras sesiones no la vuelven a poner en marcha.
                peer.wakes.store(peers::MAX_WAKES, SeqCst);
                peer.stopped.store(true, SeqCst);
                queued.clear();
                if let Some(h) = &host {
                    h.stop();
                }
                if let Some((_, p)) = &mut current {
                    let _ = p.stop();
                }
            }
            Request::Close { .. } => break,
            _ => {}
        }
    }
    peer.close();
    if let Some(s) = &store {
        s.close();
    }
    if let Some(h) = &host {
        h.stop();
    }
    if let Some((_, mut p)) = current {
        p.deny_all();
        let _ = p.stop();
        // Dar tiempo a que el rechazo llegue antes de terminar el proceso.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}
