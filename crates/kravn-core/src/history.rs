//! Conversaciones guardadas, para volver a abrirlas. Viven en la carpeta de datos de Kravn, fuera del
//! proyecto, y solo las puede leer el usuario.
//!
//! Una conversación es un archivo con una entrada por línea: lo que se pidió, lo que pasó y el
//! identificador con el que el programa del modelo puede retomarla.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context, Result};
use kravn_protocol::{Attachment, ChatInfo, Entry, Event, Hit, ProviderId, ASIDE};
use serde::{Deserialize, Serialize};

use crate::os;

/// Letras que se guardan de cada acción: alcanza para releerla sin copiar archivos enteros.
const DETAIL_CHARS: usize = 20_000;
const TITLE_CHARS: usize = 80;

#[derive(Serialize, Deserialize)]
#[serde(tag = "line", rename_all = "snake_case")]
enum Line {
    /// Con qué modelo se hizo el pedido que sigue.
    Model { provider: ProviderId, model: String },
    /// Vacío: la sesión anterior ya no sirve.
    Session { id: String },
    /// Sesión de la conversación de la que se copió.
    Fork { id: String },
    Info { title: Option<String>, group: Option<String>, archived: Option<bool> },
    Entry { entry: Entry },
}

#[derive(Debug, Clone, Default)]
pub struct Saved {
    pub model: Option<(ProviderId, String)>,
    pub session: Option<String>,
    pub fork: Option<String>,
    pub title: Option<String>,
    pub group: String,
    /// `None`: el usuario no decidió, depende de cuánto hace que no se usa.
    pub archived: Option<bool>,
    pub entries: Vec<Entry>,
}

/// Archivo de una conversación. El identificador viene del panel: no puede salir de la carpeta.
pub fn path(data: &Path, cwd: &Path, chat: &str) -> Result<PathBuf> {
    if chat.is_empty() || !chat.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        bail!("Identificador de conversación inválido");
    }
    Ok(folder(data, cwd).join(format!("{chat}.jsonl")))
}

fn folder(data: &Path, cwd: &Path) -> PathBuf {
    let name = plain_path(cwd);
    // Dos rutas distintas pueden dar el mismo nombre, y uno muy largo no entra en el disco.
    let tail: String = name.chars().rev().take(80).collect::<Vec<_>>().into_iter().rev().collect();
    data.join("chats").join(format!("{tail}-{}", crate::import::hash(cwd.to_string_lossy().as_bytes())))
}

pub fn read(path: &Path) -> Option<Saved> {
    let mut saved = Saved::default();
    for line in BufReader::new(File::open(path).ok()?).lines().map_while(Result::ok) {
        // Una línea cortada por un cierre brusco no arruina el resto.
        match serde_json::from_str(&line) {
            Ok(Line::Model { provider, model }) => saved.model = Some((provider, model)),
            Ok(Line::Session { id }) => {
                saved.session = Some(id).filter(|id| !id.is_empty());
                saved.fork = None;
            }
            Ok(Line::Fork { id }) => saved.fork = Some(id),
            Ok(Line::Info { title, group, archived }) => {
                saved.title = title.or(saved.title);
                saved.group = group.unwrap_or(saved.group);
                saved.archived = archived.or(saved.archived);
            }
            Ok(Line::Entry { entry }) => saved.entries.push(entry),
            Err(_) => {}
        }
    }
    Some(saved)
}

/// Las carpetas que tienen conversaciones guardadas y siguen existiendo, de la usada más recientemente a la más vieja.
///
/// El nombre con el que se guardan no alcanza para saber la ruta: se busca en el disco cuál coincide.
pub fn projects(data: &Path) -> Vec<PathBuf> {
    let disks = os::disks();
    let mut all: Vec<(std::time::SystemTime, PathBuf)> = crate::skills::entries(&data.join("chats")).into_iter().filter_map(|dir| {
        let name = dir.file_name()?.to_str()?.to_string();
        let chats = crate::skills::entries(&dir).into_iter().filter(|p| p.extension().is_some_and(|e| e == "jsonl"));
        let last = chats.filter_map(|p| p.metadata().ok()?.modified().ok()).max()?;
        let place = disks.iter().find_map(|d| locate(data, d, &name))?;
        Some((last, place))
    }).collect();
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    all.into_iter().map(|a| a.1).collect()
}

fn locate(data: &Path, dir: &Path, name: &str) -> Option<PathBuf> {
    let same = |p: &Path| folder(data, p).file_name().is_some_and(|n| *n == *name);
    if same(dir) {
        return Some(dir.into());
    }
    // Una ruta larga se guarda recortada: no se puede seguir desde el principio.
    let rest = |p: &Path| plain_path(p) + if p.parent().is_some() { "-" } else { "" };
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| same(p) || name.starts_with(&rest(p))).filter(|p| p.is_dir()).find_map(|p| locate(data, &p, name))
}

fn plain_path(p: &Path) -> String {
    p.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Las del proyecto, de la más reciente a la más vieja.
/// `days`: las que pasan más tiempo sin uso y sin grupo se archivan. 0: ninguna.
pub fn list(data: &Path, cwd: &Path, days: u64) -> Vec<ChatInfo> {
    let mut all: Vec<ChatInfo> = files(data, cwd).iter().filter_map(|p| info(p, days)).collect();
    all.sort_by_key(|c| std::cmp::Reverse(c.updated));
    all
}

/// Sin las preguntas aparte, que se borran si quedaron de un cierre brusco.
fn files(data: &Path, cwd: &Path) -> Vec<PathBuf> {
    let (aside, rest): (Vec<_>, Vec<_>) = crate::skills::entries(&folder(data, cwd)).into_iter().partition(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(ASIDE)));
    let old = |p: &&PathBuf| p.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t.as_secs() > 86_400);
    aside.iter().filter(old).for_each(|p| drop(std::fs::remove_file(p)));
    rest
}

/// Sin mayúsculas ni acentos. Conserva la cantidad de letras.
fn plain(text: &str) -> Vec<char> {
    let one = |c: char| match c.to_lowercase().next().unwrap_or(c) {
        'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        c if c.is_whitespace() => ' ',
        c => c,
    };
    text.chars().map(one).collect()
}

/// Dónde se dijo algo. Un resultado por conversación: el más reciente.
pub fn search(data: &Path, cwd: &Path, query: &str) -> Vec<Hit> {
    // Sin las marcas de formato: una palabra en negrita no puede cortar la frase que se busca.
    let bare = |t: &str| t.replace("**", "").replace('`', "");
    let wanted = plain(bare(query).trim());
    if wanted.is_empty() {
        return vec![];
    }
    let find = |p: &PathBuf| {
        let chat = p.file_name()?.to_str()?.strip_suffix(".jsonl")?.to_string();
        read(p)?.entries.iter().rev().find_map(|e| {
            let text = match e {
                Entry::User { text, .. } | Entry::Event { event: Event::Text { delta: text, .. } | Event::Message { text, .. } } => text,
                _ => return None,
            };
            let text = bare(text);
            let at = plain(&text).windows(wanted.len()).position(|w| w == wanted)?;
            let around: String = text.chars().skip(at.saturating_sub(30)).take(wanted.len() + 90).collect();
            let around = around.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(Hit { chat: chat.clone(), text: if at > 30 { format!("…{around}") } else { around } })
        })
    };
    files(data, cwd).iter().filter_map(find).collect()
}

fn info(path: &Path, days: u64) -> Option<ChatInfo> {
    let id = path.file_name()?.to_str()?.strip_suffix(".jsonl")?.to_string();
    let updated = path.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let saved = read(path)?;
    let title = saved.name()?;
    let (provider, model) = saved.model?;
    Some(ChatInfo { id, title, provider, model, updated, archived: saved.archived.unwrap_or(days > 0 && saved.group.is_empty() && updated + days * 86_400 < crate::peers::now()), group: saved.group })
}

impl Saved {
    /// El que eligió el usuario o, si no, lo primero que pidió.
    pub fn name(&self) -> Option<String> {
        let said = || self.entries.iter().filter_map(|e| if let Entry::User { text, attachments, .. } = e { Some((text, attachments)) } else { None });
        // Si empezó con un adjunto solo, el nombre lo da lo primero que escriba.
        let first = || said().map(|s| s.0.clone()).find(|t| !t.trim().is_empty()).or_else(|| said().next().map(|(t, a)| crate::attach::named(t, a)));
        let text = self.title.clone().filter(|t| !t.trim().is_empty()).or_else(first)?;
        Some(text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(TITLE_CHARS).collect())
    }
}

/// Cambia el nombre, el grupo o si está archivada, sin moverla de lugar en la lista.
pub fn edit(path: &Path, title: Option<String>, group: Option<String>, archived: Option<bool>) -> Result<()> {
    let time = path.metadata()?.modified()?;
    Log::new(path.into(), None).write(&[Line::Info { title, group, archived }]);
    File::options().append(true).open(path)?.set_modified(time)?;
    Ok(())
}

/// La sesión guardada no se puede retomar: la próxima vez se sigue con el texto.
pub fn forget_session(path: &Path) {
    Log::new(path.into(), None).write(&[Line::Session { id: String::new() }]);
}

pub fn fork(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        bail!("Ya existe esa conversación");
    }
    let saved = read(from).context("No se encontró la conversación")?;
    let lines = std::fs::read_to_string(from)?;
    let keep: String = lines.lines().filter(|l| matches!(serde_json::from_str(l), Ok(Line::Model { .. } | Line::Entry { .. }))).map(|l| format!("{l}\n")).collect();
    let mut f = os::private(OpenOptions::new().create_new(true).write(true)).open(to)?;
    f.write_all(keep.as_bytes())?;
    let title = saved.name().map(|n| format!("{n} (copia)"));
    let mut lines = vec![Line::Info { title, group: Some(saved.group), archived: None }];
    lines.extend(saved.session.or(saved.fork).map(|id| Line::Fork { id }));
    Log::new(to.into(), None).write(&lines);
    Ok(())
}

/// Guarda una sesión de otro programa. `session`: con cuál puede seguir, desde una copia.
pub fn import(to: &Path, from: &str, provider: ProviderId, session: Option<String>, s: crate::outside::Session) -> Result<()> {
    if to.exists() {
        bail!("Ya existe esa conversación");
    }
    let text = to.with_extension("md");
    let log = Log::new(to.into(), None);
    let mut lines = vec![Line::Model { provider, model: s.model }, Line::Info { title: Some(s.title.clone()), group: None, archived: None }];
    let copy = crate::outside::markdown(&s.title, &s.entries);
    lines.extend(s.entries.into_iter().map(|entry| Line::Entry { entry }));
    let note = Event::Tool { chat: String::new(), id: "import".into(), title: format!("Traída de {from}"), detail: text.display().to_string(), done: true, ok: true, about: String::new(), output: String::new() };
    lines.push(Line::Entry { entry: Entry::Event { event: note } });
    lines.extend(session.map(|id| Line::Fork { id }));
    log.write(&lines);
    if !to.exists() {
        bail!("No se pudo guardar la conversación");
    }
    os::private(OpenOptions::new().create(true).write(true).truncate(true)).open(&text)?.write_all(copy.as_bytes())?;
    Ok(())
}

/// La lleva a otra carpeta. La sesión del programa es de la carpeta anterior: sigue con lo hablado.
pub fn transfer(data: &Path, from: &Path, to: &Path, chat: &str) -> Result<()> {
    let (old, new) = (path(data, from, chat)?, path(data, to, chat)?);
    std::fs::create_dir_all(new.parent().context("sin carpeta")?)?;
    if new.exists() {
        bail!("Ya existe esa conversación");
    }
    let time = old.metadata()?.modified()?;
    std::fs::rename(&old, &new).context("No se pudo mover la conversación")?;
    let _ = std::fs::rename(old.with_extension("md"), new.with_extension("md"));
    forget_session(&new);
    File::options().append(true).open(new)?.set_modified(time)?;
    Ok(())
}

pub fn delete(path: &Path) -> Result<()> {
    let _ = std::fs::remove_file(path.with_extension("md"));
    std::fs::remove_file(path).context("No se pudo borrar la conversación")
}

/// Lo hablado, como texto, para un modelo que no puede retomar su propia sesión. Se queda con lo último.
pub fn transcript(entries: &[Entry], max: usize) -> Option<String> {
    let mut parts = vec![];
    let mut size = 0;
    for e in entries.iter().rev() {
        let part = match e {
            Entry::User { text, attachments, .. } if text.trim().is_empty() => format!("Usuario: (mandó {})", crate::attach::named(text, attachments)),
            Entry::User { text, .. } => format!("Usuario: {}", text.trim()),
            Entry::Event { event: Event::Text { delta, .. } } if !delta.trim().is_empty() => format!("Asistente: {}", delta.trim()),
            Entry::Event { event: Event::Message { from, text, .. } } => format!("Mensaje de otra sesión ({from}): {}", text.trim()),
            _ => continue,
        };
        size += part.chars().count();
        if size > max && !parts.is_empty() {
            break;
        }
        parts.push(if size > max { part.chars().take(max).collect() } else { part });
    }
    parts.reverse();
    (!parts.is_empty()).then(|| format!("<conversacion_anterior>\n{}\n</conversacion_anterior>\n\nSeguimos esa conversación. Pedido de ahora:", parts.join("\n\n")))
}

/// Escribe una conversación a medida que ocurre.
#[derive(Default)]
pub struct Log {
    path: Option<PathBuf>,
    /// Los textos llegan de a pedacitos: se juntan en una sola entrada.
    pending: Option<Event>,
    session: Option<String>,
}

impl Log {
    pub fn new(path: PathBuf, session: Option<String>) -> Self {
        // Si un cierre brusco cortó la última línea, lo que sigue no se tiene que pegar a ella.
        if let Ok(mut f) = OpenOptions::new().append(true).open(&path) {
            let _ = f.write_all(b"\n");
        }
        Log { path: Some(path), pending: None, session }
    }

    pub fn user(&mut self, provider: ProviderId, model: &str, text: &str, attachments: &[Attachment]) {
        self.flush();
        self.write(&[Line::Model { provider, model: model.into() }, Line::Entry { entry: Entry::User { text: text.into(), at: Some(crate::peers::now()), attachments: attachments.iter().filter(|a| a.chosen()).cloned().collect() } }]);
    }

    pub fn observe(&mut self, e: &Event) {
        match (e, &mut self.pending) {
            (Event::Text { delta, .. }, Some(Event::Text { delta: old, .. })) | (Event::Thinking { delta, .. }, Some(Event::Thinking { delta: old, .. })) => old.push_str(delta),
            (Event::Text { .. } | Event::Thinking { .. }, _) => {
                self.flush();
                self.pending = Some(e.clone());
            }
            (Event::Tool { done: true, .. } | Event::Error { .. } | Event::Message { .. } | Event::Changes { .. } | Event::Restored { .. } | Event::Tasks { .. } | Event::Ended { .. }, _) => {
                self.flush();
                let mut event = e.clone();
                if let Event::Tool { detail, .. } = &mut event {
                    if let Some((at, _)) = detail.char_indices().nth(DETAIL_CHARS) {
                        detail.truncate(at);
                        detail.push('…');
                    }
                }
                self.write(&[Line::Entry { entry: Entry::Event { event } }]);
            }
            // Una acción que empieza cierra el texto anterior, así quedan en orden.
            (Event::Tool { .. } | Event::Done { .. }, _) => self.flush(),
            _ => {}
        }
    }

    /// Todo lo hablado, con lo que se está escribiendo ahora.
    pub fn whole(&self) -> Option<Saved> {
        let mut saved = read(self.path.as_ref()?)?;
        saved.entries.extend(self.pending.clone().map(|event| Entry::Event { event }));
        Some(saved)
    }

    pub fn session(&mut self, id: Option<String>) {
        if let Some(id) = id.filter(|id| self.session.as_ref() != Some(id)) {
            self.write(&[Line::Session { id: id.clone() }]);
            self.session = Some(id);
        }
    }

    pub fn flush(&mut self) {
        if let Some(event) = self.pending.take() {
            if !matches!(&event, Event::Text { delta, .. } | Event::Thinking { delta, .. } if delta.trim().is_empty()) {
                self.write(&[Line::Entry { entry: Entry::Event { event } }]);
            }
        }
    }

    /// Si no se puede guardar, la conversación sigue igual.
    fn write(&self, lines: &[Line]) {
        let Some(path) = &self.path else { return };
        let text: String = lines.iter().filter_map(|l| serde_json::to_string(l).ok()).map(|l| l + "\n").collect();
        let _ = path.parent().map(os::private_dir);
        let file = os::private(OpenOptions::new().create(true).append(true)).open(path);
        let _ = file.and_then(|mut f| f.write_all(text.as_bytes()));
    }
}

impl Drop for Log {
    /// Al cerrar el editor en medio de una respuesta, se guarda lo que llegó.
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_keeps_what_the_user_attached() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.jsonl"), dir.path().join("b.jsonl"));
        let image = Attachment::Image { name: "captura.png".into(), media_type: "image/png".into(), data: "AAAA".into() };
        let file = |open| Attachment::File { path: "/x/a.rs".into(), from: None, to: None, open };
        let mut log = Log::new(from.clone(), None);
        log.user(ProviderId::Claude, "opus", "mirá", &[image.clone(), file(false), file(true)]);
        log.user(ProviderId::Claude, "opus", "sin nada", &[]);
        fork(&from, &to).unwrap();
        for path in [&from, &to] {
            let said: Vec<_> = read(path).unwrap().entries.into_iter().filter_map(|e| if let Entry::User { attachments, .. } = e { Some(attachments) } else { None }).collect();
            // El que solo estaba abierto en el editor no lo adjuntó el usuario.
            assert_eq!(said, [vec![image.clone(), file(false)], vec![]]);
        }
        let alone = dir.path().join("c.jsonl");
        let mut log = Log::new(alone.clone(), None);
        log.user(ProviderId::Claude, "opus", "", &[image.clone()]);
        let saved = read(&alone).unwrap();
        assert_eq!(saved.name().as_deref(), Some("captura.png"));
        assert!(transcript(&saved.entries, 1000).unwrap().contains("Usuario: (mandó captura.png)"));
        log.user(ProviderId::Claude, "opus", "arreglalo", &[]);
        assert_eq!(read(&alone).unwrap().name().as_deref(), Some("arreglalo"));
        // Las conversaciones viejas no los tienen.
        assert!(matches!(serde_json::from_str(r#"{"kind":"user","text":"x"}"#).unwrap(), Entry::User { attachments, .. } if attachments.is_empty()));
    }

    #[test]
    fn moving_a_conversation_keeps_what_was_said_but_not_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Path::new("/a"), Path::new("/b"));
        let from = path(dir.path(), a, "x").unwrap();
        std::fs::create_dir_all(from.parent().unwrap()).unwrap();
        let mut log = Log::new(from.clone(), None);
        log.user(ProviderId::Claude, "opus", "hola", &[]);
        log.session(Some("s1".into()));
        transfer(dir.path(), a, b, "x").unwrap();
        let saved = read(&path(dir.path(), b, "x").unwrap()).unwrap();
        assert_eq!((from.exists(), saved.session, saved.entries.len()), (false, None, 1));
        assert!(transfer(dir.path(), a, b, "x").is_err());
    }

    fn text(d: &str) -> Event {
        Event::Text { chat: "c".into(), delta: d.into() }
    }

    fn tool(done: bool) -> Event {
        Event::Tool { chat: "c".into(), id: "1".into(), title: "Leer".into(), detail: "ñ".repeat(DETAIL_CHARS + 5), done, ok: true, about: String::new(), output: String::new() }
    }

    #[test]
    fn finds_the_projects_that_have_conversations() {
        let data = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir_in(if cfg!(unix) { "/tmp".into() } else { os::real(&std::env::temp_dir()).unwrap() }).unwrap();
        // Los tres nombres se parecen: decide la huella de la ruta.
        for (name, chat) in [("mi app", true), ("mi-app", true), ("mi", false), ("borrada", true)] {
            let dir = base.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            if chat {
                Log::new(path(data.path(), &dir, "c").unwrap(), None).user(ProviderId::Claude, "opus", "hola", &[]);
            }
        }
        std::fs::remove_dir(base.path().join("borrada")).unwrap();
        let mut found = projects(data.path());
        found.sort();
        assert_eq!(found, [base.path().join("mi app"), base.path().join("mi-app")]);
    }

    #[test]
    fn a_conversation_comes_back_in_order() {
        let data = tempfile::tempdir().unwrap();
        let cwd = Path::new("/a/mi proyecto");
        let file = path(data.path(), cwd, "c-1").unwrap();
        let mut log = Log::new(file.clone(), None);
        log.user(ProviderId::Claude, "opus", "  arreglá\nel ñandú ", &[]);
        log.session(Some("s1".into()));
        log.session(Some("s1".into()));
        for e in [text("ho"), text("la"), tool(false), tool(false), tool(true), text("fin"), Event::Done { chat: "c".into() }] {
            log.observe(&e);
        }
        log.observe(&text("a medias"));
        drop(log);
        std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"{\"line\":\"entr").unwrap();
        Log::new(file.clone(), None).user(ProviderId::Claude, "opus", "después del corte", &[]);
        let mut saved = read(&file).unwrap();
        assert!(matches!(saved.entries.pop(), Some(Entry::User { text, .. }) if text == "después del corte"));
        assert_eq!((saved.model, saved.session.as_deref()), (Some((ProviderId::Claude, "opus".into())), Some("s1")));
        let texts: Vec<String> = saved.entries.iter().map(|e| match e {
            Entry::User { text, .. } => text.clone(),
            Entry::Event { event: Event::Text { delta, .. } } => delta.clone(),
            Entry::Event { event: Event::Tool { detail, .. } } => format!("acción {}", detail.chars().count()),
            _ => "?".into(),
        }).collect();
        assert_eq!(texts, ["  arreglá\nel ñandú ", "hola", "acción 20001", "fin", "a medias"]);
        #[cfg(unix)]
        for (path, bits) in [(file.as_path(), 0o600), (file.parent().unwrap(), 0o700)] {
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&path.metadata().unwrap().permissions()) & 0o777, bits);
        }

        let all = list(data.path(), cwd, 0);
        assert_eq!((all.len(), all[0].id.as_str(), all[0].title.as_str()), (1, "c-1", "arreglá el ñandú"));
        assert!(list(data.path(), Path::new("/a/mi-proyecto"), 0).is_empty());
        delete(&file).unwrap();
        assert!(list(data.path(), cwd, 0).is_empty());
    }

    #[test]
    fn ids_stay_inside_the_folder() {
        for id in ["", "../x", "a/b", "a.b"] {
            assert!(path(Path::new("/d"), Path::new("/p"), id).is_err(), "{id}");
        }
    }

    #[test]
    fn finds_what_was_said_and_archives_what_is_not_used() {
        let data = tempfile::tempdir().unwrap();
        let cwd = Path::new("/a");
        let new = |id: &str, text: &str| {
            let file = path(data.path(), cwd, id).unwrap();
            Log::new(file.clone(), None).user(ProviderId::Codex, "m", text, &[]);
            file
        };
        let old = new("c", "Arreglá la\nFUNCIÓN que suma los números del carrito cuando hay descuentos por cantidad");
        new("d", "queda **otra** cosa");
        new("aside-1", "función aparte");
        let hits = search(data.path(), cwd, "funcion que");
        assert_eq!((hits.len(), hits[0].chat.as_str()), (1, "c"));
        assert!(hits[0].text.starts_with("Arreglá la FUNCIÓN que suma"));
        assert!(search(data.path(), cwd, "números del carrito")[0].text.starts_with('…'));
        assert_eq!(search(data.path(), cwd, "otra cosa")[0].text, "queda otra cosa");
        assert!(search(data.path(), cwd, " ").is_empty());

        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 86_400);
        File::options().append(true).open(&old).unwrap().set_modified(past).unwrap();
        let archived = |days| list(data.path(), cwd, days).into_iter().map(|c| (c.id, c.archived)).collect::<Vec<_>>();
        assert_eq!(archived(14), [("d".to_string(), false), ("c".into(), true)]);
        assert!(archived(0).iter().chain(&archived(30)).all(|c| !c.1));
        edit(&old, None, None, Some(false)).unwrap();
        assert!(archived(14).iter().all(|c| !c.1));
    }

    #[test]
    fn a_conversation_can_be_renamed_grouped_archived_and_forked() {
        let data = tempfile::tempdir().unwrap();
        let cwd = Path::new("/a");
        let (file, copy) = (path(data.path(), cwd, "c").unwrap(), path(data.path(), cwd, "d").unwrap());
        let mut log = Log::new(file.clone(), None);
        log.user(ProviderId::Codex, "m", "hola", &[]);
        log.session(Some("s1".into()));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(500);
        File::options().append(true).open(&file).unwrap().set_modified(old).unwrap();
        let before = list(data.path(), cwd, 0)[0].updated;
        edit(&file, Some("Rutas".into()), Some("Web".into()), None).unwrap();
        edit(&file, None, None, Some(true)).unwrap();
        let c = &list(data.path(), cwd, 0)[0];
        assert_eq!((c.title.as_str(), c.group.as_str(), c.archived, c.updated), ("Rutas", "Web", true, before));
        fork(&file, &copy).unwrap();
        let s = read(&copy).unwrap();
        assert_eq!((s.name().as_deref(), s.session, s.fork.as_deref(), s.archived == Some(true), s.entries.len()), (Some("Rutas (copia)"), None, Some("s1"), false, 1));
        assert!(fork(&file, &copy).is_err());
        Log::new(copy.clone(), None).session(Some("s2".into()));
        assert_eq!(read(&copy).map(|s| (s.session, s.fork)), Some((Some("s2".into()), None)));
        forget_session(&copy);
        assert_eq!(read(&copy).unwrap().session, None);
    }

    #[test]
    fn transcript_keeps_the_latest() {
        let entry = |t: &str| Entry::User { text: t.into(), at: None, attachments: vec![] };
        let all = [entry("viejo"), entry(&"x".repeat(50)), Entry::Event { event: text("respuesta") }];
        let t = transcript(&all, 80).unwrap();
        assert!(!t.contains("viejo") && t.contains("Usuario: xxx") && t.contains("Asistente: respuesta"), "{t}");
        assert!(transcript(&[], 10).is_none());
    }
}
