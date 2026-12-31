//! Estado de una conversación, sin nada de interfaz.

use kravn_say::say;
use kravn_protocol::{Attachment, Change, Entry, Event, Outcome, Proposed, Question, Task, TaskStatus};

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Los adjuntos se comparten: la conversación se copia en cada cambio, y una imagen pesa.
    User(String, std::sync::Arc<[Attachment]>),
    /// Lo que escribió otra conversación.
    Peer { from: String, model: String, text: String },
    Assistant(String),
    Thinking(String),
    Tool { id: String, kind: Kind, title: String, detail: String, about: String, output: String, done: bool, ok: bool },
    /// Archivos que cambiaron en un pedido. `undone`: los que se deshicieron.
    Changes { before: String, after: String, files: Vec<Change>, undone: Vec<String>, kept: Vec<String> },
    Error(String),
    /// Cierre de un pedido: cómo terminó y cuántos segundos llevó.
    Ended(Outcome, u64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Command,
    /// Un aviso o lo que contestó el usuario: siempre a la vista.
    Note,
    Other,
}

impl Kind {
    /// Antes de traducir el título.
    fn of(title: &str) -> Self {
        match title {
            "Comando" | "Ejecutar comando" => Kind::Command,
            "Tu respuesta" => Kind::Note,
            t if t.starts_with("Aviso: ") || t.starts_with("Workflow «") || t.starts_with("Agente ") => Kind::Note,
            _ => Kind::Other,
        }
    }
}

impl Body {
    /// Un paso del modelo, en pocas palabras.
    pub fn step(&self) -> Option<String> {
        let Body::Tool { kind, title, detail, about, .. } = self else { return None };
        Some(match kind {
            _ if !about.is_empty() => about.clone(),
            Kind::Command => first_line(detail).into(),
            _ => crate::compose::short_title(title),
        })
    }
}

pub fn first_line(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default()
}

/// "6 comandos · 3 pasos más". El razonamiento no se cuenta.
pub fn count(items: &[Item]) -> String {
    let tools: Vec<_> = items.iter().filter_map(|i| if let Body::Tool { kind, ok, .. } = &i.body { Some((*kind, *ok)) } else { None }).collect();
    let commands = tools.iter().filter(|t| t.0 == Kind::Command).count();
    let failed = tools.iter().filter(|t| !t.1).count();
    let mut parts = vec![];
    match commands {
        0 => {}
        1 => parts.push(say("1 comando")),
        n => parts.push(say(&format!("{n} comandos"))),
    }
    match (tools.len() - commands, commands) {
        (0, _) => {}
        (1, 0) => parts.push(say("1 paso")),
        (n, 0) => parts.push(say(&format!("{n} pasos"))),
        (1, _) => parts.push(say("1 paso más")),
        (n, _) => parts.push(say(&format!("{n} pasos más"))),
    }
    if failed > 0 {
        parts.push(say(&format!("{failed} con error")));
    }
    parts.join(" · ")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: usize,
    /// Cambia cuando cambia el contenido, para redibujar solo este elemento.
    pub version: usize,
    /// Cuándo lo mandó el usuario, en segundos desde 1970.
    pub at: Option<u64>,
    pub body: Body,
}

/// Lo que ocupa un lugar en la conversación: un elemento o, en la vista sin pasos, varios juntos.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: usize,
    pub version: usize,
    pub items: Vec<Item>,
    pub steps: bool,
    /// Primer mensaje de un día nuevo.
    pub new_day: bool,
}

/// `offset`: segundos entre la hora local y la universal.
pub fn rows(items: &[Item], compact: bool, offset: i64) -> Vec<Row> {
    let mut all: Vec<Row> = vec![];
    let mut day = None;
    for i in items {
        let step = compact && matches!(i.body, Body::Tool { kind: Kind::Command | Kind::Other, .. } | Body::Thinking(_));
        if let Some(last) = all.last_mut().filter(|r| step && r.steps) {
            last.version += i.version + 1;
            last.items.push(i.clone());
            continue;
        }
        let mut new_day = false;
        if let Some(at) = i.at {
            let this = (at as i64 + offset).div_euclid(86_400);
            new_day = day != Some(this);
            day = Some(this);
        }
        all.push(Row { key: i.key, version: i.version, items: vec![i.clone()], steps: step, new_day });
    }
    all
}

/// "1 h 5 min", "2 min 8 s", "40 s".
pub fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let parts = match (h, m) {
        (0, 0) => vec![(s.max(1), say("s"))],
        (0, _) => vec![(m, say("min")), (s, say("s"))],
        _ => vec![(h, say("h")), (m, say("min"))],
    };
    parts.into_iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n} {unit}")).collect::<Vec<_>>().join(" ")
}

/// Cuándo empezó la respuesta en curso: con el primer mensaje después de que terminó la anterior.
pub fn began(items: &[Item]) -> Option<u64> {
    items.iter().rev().take_while(|i| !matches!(i.body, Body::Ended(..))).filter_map(|i| i.at).last()
}

/// "Trabajando… 2 min 5 s". Si un paso lleva rato sin novedades lo dice: no es que se colgó.
pub fn working(total: u64, quiet: u64) -> String {
    match quiet {
        0..60 => say(&format!("Trabajando… {}", duration(total))),
        _ => say(&format!("Trabajando… {} · el paso actual lleva {}", duration(total), duration(quiet))),
    }
}

/// Un agente o un workflow de esta conversación.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    /// El elemento donde está su línea.
    pub key: usize,
    pub title: String,
    /// Lo último que hizo.
    pub step: String,
    pub done: bool,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub files: Vec<Proposed>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub id: String,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatState {
    /// Distingue una conversación recién cargada de la que estaba en pantalla.
    pub stamp: usize,
    pub items: Vec<Item>,
    pub asks: Vec<Ask>,
    pub questions: Vec<Asked>,
    pub tasks: Vec<Task>,
    /// Lugar usado y total de la memoria del modelo.
    pub usage: Option<(u64, u64)>,
    pub busy: bool,
    /// Trabaja en una copia separada del proyecto.
    pub isolated: bool,
}

impl ChatState {
    fn push(&mut self, body: Body) {
        self.items.push(Item { key: self.items.len(), version: 0, at: None, body });
    }

    fn said(&mut self, text: String, at: Option<u64>, attachments: Vec<Attachment>) {
        self.push(Body::User(text, attachments.into()));
        self.items.last_mut().unwrap().at = at;
    }

    pub fn user(&mut self, text: String, at: u64, attachments: Vec<Attachment>) {
        if self.tasks.iter().all(|t| t.status == TaskStatus::Completed) {
            self.tasks.clear();
        }
        self.said(text, Some(at), attachments);
        self.busy = true;
    }

    /// Una conversación guardada, tal como se veía.
    pub fn restore(entries: Vec<Entry>) -> Self {
        let mut s = ChatState::default();
        static LOADED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        s.stamp = LOADED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for e in entries {
            match e {
                Entry::User { text, at, attachments } => s.said(text, at, attachments),
                Entry::Event { event } => s.apply(event),
            }
        }
        s
    }

    /// Los que trabajan y los que ya terminaron desde el último mensaje del usuario.
    pub fn agents(&self) -> Vec<Agent> {
        let asked = self.items.iter().rposition(|i| matches!(i.body, Body::User(..))).unwrap_or(0);
        self.items.iter().enumerate().filter_map(|(n, i)| match &i.body {
            Body::Tool { id, title, detail, done, ok, .. } if (id.starts_with("agent-") || id.starts_with("workflow-")) && (!done || n >= asked) => {
                let step = detail.lines().rev().find_map(|l| l.strip_prefix("· ")).unwrap_or_default();
                Some(Agent { key: i.key, title: title.clone(), step: step.into(), done: *done, ok: *ok })
            }
            _ => None,
        }).collect()
    }

    pub fn answered(&mut self, id: &str) {
        self.asks.retain(|a| a.id != id);
        self.questions.retain(|a| a.id != id);
    }

    /// Cuánto de la memoria del modelo está usado, de 0 a 100.
    pub fn used(&self) -> Option<u64> {
        self.usage.filter(|u| u.1 > 0).map(|(used, window)| (used * 100 / window).min(100))
    }

    /// Cada archivo que sigue cambiado y la copia anterior al primer cambio.
    pub fn changed(&self) -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = vec![];
        for i in &self.items {
            let Body::Changes { before, files, undone, .. } = &i.body else { continue };
            for f in files.iter().filter(|f| !undone.contains(&f.path)) {
                if !all.iter().any(|(p, _)| *p == f.path) {
                    all.push((f.path.clone(), before.clone()));
                }
            }
        }
        all
    }

    pub fn apply(&mut self, e: Event) {
        match e {
            Event::Text { delta, .. } => match self.items.last_mut() {
                Some(Item { body: Body::Assistant(t), version, .. }) => {
                    t.push_str(&delta);
                    *version += 1;
                }
                // Un separador suelto no abre un mensaje nuevo.
                _ if delta.trim().is_empty() => {}
                _ => self.push(Body::Assistant(delta)),
            },
            Event::Thinking { delta, .. } => match self.items.last_mut() {
                Some(Item { body: Body::Thinking(t), version, .. }) => {
                    t.push_str(&delta);
                    *version += 1;
                }
                _ => self.push(Body::Thinking(delta)),
            },
            Event::Tool { id, title, detail, done, ok, about, output, .. } => {
                let kind = Kind::of(&title);
                let (title, detail) = crate::compose::context(&title, &detail).unwrap_or_else(|| (say(&title), detail));
                let new = Body::Tool { id: id.clone(), kind, title, detail, about, output, done, ok };
                let old = self.items.iter_mut().rev().find(|i| matches!(&i.body, Body::Tool { id: x, .. } if *x == id));
                match old {
                    Some(i) => {
                        i.body = new;
                        i.version += 1;
                    }
                    None => self.push(new),
                }
            }
            Event::Permission { id, title, detail, files, .. } => self.asks.push(Ask { id, title: say(&title), detail, files }),
            Event::Question { id, questions, .. } => self.questions.push(Asked { id, questions }),
            Event::Tasks { tasks, .. } => self.tasks = tasks,
            Event::Usage { used, window, .. } => self.usage = Some((used, window)),
            Event::Isolated { on, .. } => self.isolated = on,
            Event::Changes { before, after, files, .. } => self.push(Body::Changes { before, after, files, undone: vec![], kept: vec![] }),
            Event::Restored { before: b, after: a, paths, undone: undo, kept: why, .. } => {
                for i in &mut self.items {
                    if let Body::Changes { before, after, undone, kept, .. } = &mut i.body {
                        if *before == b && *after == a {
                            undone.retain(|p| !paths.contains(p));
                            if undo {
                                undone.extend(paths.iter().cloned());
                            }
                            *kept = why.clone();
                            i.version += 1;
                        }
                    }
                }
            }
            Event::Message { from, model, text, .. } => self.push(Body::Peer { from, model, text }),
            Event::Started { .. } => self.busy = true,
            Event::Asked { text, attachments, .. } => self.user(text, (js_sys::Date::now() / 1000.0) as u64, attachments),
            Event::Settled { id, .. } => self.answered(&id),
            Event::Error { message, .. } => self.push(Body::Error(say(&message))),
            Event::Ended { outcome, seconds, .. } => self.push(Body::Ended(outcome, seconds)),
            Event::Done { .. } => {
                self.busy = false;
                // Si el programa se cerró de golpe, sus agentes ya no van a avisar.
                for i in &mut self.items {
                    if let Body::Tool { id, done: done @ false, ok, .. } = &mut i.body {
                        if id.starts_with("agent-") {
                            (*done, *ok) = (true, false);
                            i.version += 1;
                        }
                    }
                }
                self.asks.clear();
                self.questions.clear();
            }
            // No pertenecen a una conversación: los atiende el panel.
            Event::Provider { .. } | Event::Outside { .. } | Event::Imported { .. } | Event::SignedOut { .. } | Event::SignIn { .. } | Event::Skills { .. } | Event::Files { .. } | Event::Chats { .. } | Event::Sessions { .. } | Event::History { .. } | Event::Attach { .. } | Event::Editor { .. } | Event::Limits { .. } | Event::Plan { .. } | Event::Diff { .. } | Event::Editing { .. } | Event::Found { .. } | Event::Suggestion { .. } | Event::Moded { .. } | Event::Connected { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(d: &str) -> Event {
        Event::Text { chat: "c".into(), delta: d.into() }
    }

    #[test]
    fn says_how_long_it_has_been_working() {
        let mut s = ChatState::default();
        s.user("uno".into(), 100, vec![]);
        s.apply(Event::Ended { chat: "c".into(), outcome: Outcome::Completed, seconds: 5 });
        assert_eq!(began(&s.items), None);
        s.user("dos".into(), 200, vec![]);
        s.user("apurate".into(), 260, vec![]);
        assert_eq!(began(&s.items), Some(200));
        assert_eq!(working(65, 5), "Trabajando… 1 min 5 s");
        assert_eq!(working(700, 600), "Trabajando… 11 min 40 s · el paso actual lleva 10 min");
    }

    #[test]
    fn steps_are_counted_and_notes_stay_in_sight() {
        let mut s = ChatState::default();
        let mut step = |title: &str, detail: &str, about: &str, ok| s.apply(Event::Tool { chat: "c".into(), id: format!("{title}{detail}"), title: title.into(), detail: detail.into(), done: true, ok, about: about.into(), output: String::new() });
        step("Ejecutar comando", "ls", "Ver la carpeta", true);
        step("Comando", "\npwd\nls", "", false);
        step("Leer /a/b.rs", "", "", true);
        step("Aviso: algo", "", "", true);
        step("Comando", "df", "", true);
        let all = rows(&s.items, true, 0);
        assert_eq!(all.iter().map(|r| (r.items.len(), r.steps)).collect::<Vec<_>>(), [(3, true), (1, false), (1, true)]);
        assert_eq!(count(&all[0].items), "2 comandos · 1 paso más · 1 con error");
        assert_eq!(count(&all[2].items), "1 comando");
        assert_eq!(all[0].items.iter().filter_map(|i| i.body.step()).collect::<Vec<_>>(), ["Ver la carpeta", "pwd", "Leer b.rs"]);
    }

    #[test]
    fn text_deltas_join_one_message() {
        let mut s = ChatState::default();
        s.apply(text("ho"));
        s.apply(text("la"));
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].body, Body::Assistant("hola".into()));
    }

    #[test]
    fn a_saved_conversation_looks_the_same_and_is_not_busy() {
        let s = ChatState::restore(vec![Entry::User { text: "hola".into(), at: None, attachments: vec![] }, Entry::Event { event: text("qué tal") }, Entry::User { text: "chau".into(), at: None, attachments: vec![] }]);
        assert_eq!(s.items.iter().map(|i| i.key).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(s.items[1].body, Body::Assistant("qué tal".into()));
        assert!(!s.busy);
    }

    #[test]
    fn another_session_can_put_it_to_work() {
        let mut s = ChatState::default();
        s.apply(Event::Message { chat: "c".into(), from: "Rutas".into(), model: "Codex m".into(), text: "hola".into() });
        assert!(!s.busy);
        s.apply(Event::Started { chat: "c".into() });
        assert!(s.busy);
        s.apply(Event::Done { chat: "c".into() });
        assert!(!s.busy && matches!(&s.items[0].body, Body::Peer { from, .. } if from == "Rutas"));
    }

    #[test]
    fn undone_files_leave_the_review_and_come_back() {
        let mut s = ChatState::default();
        let file = |p: &str| Change { path: p.into(), added: 1, removed: 0 };
        let changes = |b: &str, a: &str, f: &[&str]| Event::Changes { chat: "c".into(), before: b.into(), after: a.into(), files: f.iter().map(|p| file(p)).collect() };
        s.apply(changes("1", "2", &["a", "b"]));
        s.apply(changes("2", "3", &["b", "c"]));
        let all = |s: &ChatState| s.changed().into_iter().map(|(p, b)| p + &b).collect::<Vec<_>>();
        assert_eq!(all(&s), ["a1", "b1", "c2"]);
        let restored = |undone| Event::Restored { chat: "c".into(), before: "1".into(), after: "2".into(), paths: vec!["a".into()], undone, kept: vec!["b: cambió".into()] };
        s.apply(restored(true));
        assert_eq!((all(&s), s.items[0].version), (vec!["b1".to_string(), "c2".into()], 1));
        s.apply(restored(false));
        assert_eq!(all(&s).len(), 3);
    }

    #[test]
    fn steps_fold_together_and_each_day_is_marked_once() {
        let tool = |id: &str| Entry::Event { event: Event::Tool { chat: "c".into(), id: id.into(), title: "t".into(), detail: String::new(), done: true, ok: true, about: String::new(), output: String::new() } };
        let user = |at| Entry::User { text: "x".into(), at: Some(at), attachments: vec![] };
        let s = ChatState::restore(vec![user(10), tool("1"), tool("2"), Entry::Event { event: text("a") }, tool("3"), user(80_000), user(86_390)]);
        let see = |compact, offset| rows(&s.items, compact, offset).iter().map(|r| (r.items.len(), r.steps, r.new_day)).collect::<Vec<_>>();
        assert_eq!(see(true, 0), [(1, false, true), (2, true, false), (1, false, false), (1, true, false), (1, false, false), (1, false, false)]);
        assert_eq!(see(false, 0).len(), 7);
        // Una hora más al este, el último ya es del día siguiente.
        assert!(see(true, 3600).last().unwrap().2);
    }

    #[test]
    fn finished_tasks_go_away_with_the_next_message() {
        let mut s = ChatState::default();
        let list = |status| Event::Tasks { chat: "c".into(), tasks: vec![Task { text: "t".into(), status }] };
        s.apply(list(TaskStatus::InProgress));
        s.user("x".into(), 1, vec![]);
        assert_eq!(s.tasks.len(), 1);
        s.apply(list(TaskStatus::Completed));
        s.user("y".into(), 1, vec![]);
        assert!(s.tasks.is_empty());
        s.apply(Event::Usage { chat: "c".into(), used: 50, window: 200 });
        assert_eq!(s.used(), Some(25));
    }

    #[test]
    fn the_end_of_a_request_stays_in_the_conversation() {
        let s = ChatState::restore(vec![Entry::Event { event: text("listo") }, Entry::Event { event: Event::Ended { chat: "c".into(), outcome: Outcome::Completed, seconds: 66 } }]);
        assert_eq!(s.items[1].body, Body::Ended(Outcome::Completed, 66));
        assert_eq!([0, 40, 60, 66, 3600, 3725].map(duration), ["1 s", "40 s", "1 min", "1 min 6 s", "1 h", "1 h 2 min"]);
    }

    #[test]
    fn agents_show_who_works_and_who_finished() {
        let mut s = ChatState::default();
        let agent = |id: &str, detail: &str, done| Event::Tool { chat: "c".into(), id: id.into(), title: format!("Agente {id} · x"), detail: detail.into(), done, ok: done, about: String::new(), output: String::new() };
        s.user("uno".into(), 1, vec![]);
        s.apply(agent("agent-viejo", "", true));
        s.user("dos".into(), 2, vec![]);
        s.apply(agent("agent-a", "la tarea\n· Leer a\n· Leer b", false));
        s.apply(agent("agent-b", "", true));
        s.apply(agent("otra", "", false));
        let seen = |s: &ChatState| s.agents().into_iter().map(|a| (a.title, a.step, a.done, a.ok)).collect::<Vec<_>>();
        assert_eq!(seen(&s), [("Agente agent-a · x".into(), "Leer b".into(), false, false), ("Agente agent-b · x".into(), String::new(), true, true)]);
        // Se escribe mientras trabaja: sigue a la vista.
        s.user("tres".into(), 3, vec![]);
        assert_eq!(seen(&s).len(), 1);
        // Terminó el pedido sin que avisara: no queda como si trabajara.
        s.apply(Event::Done { chat: "c".into() });
        assert!(s.agents().is_empty());
    }

    #[test]
    fn done_clears_pending_permission() {
        let mut s = ChatState::default();
        s.user("x".into(), 1, vec![]);
        s.apply(Event::Permission { chat: "c".into(), id: "1".into(), title: "t".into(), detail: "d".into(), files: vec![] });
        assert_eq!(s.asks.len(), 1);
        s.apply(Event::Done { chat: "c".into() });
        assert!(s.asks.is_empty() && !s.busy);
    }

    #[test]
    fn tool_completion_updates_same_item() {
        let mut s = ChatState::default();
        for done in [false, true] {
            s.apply(Event::Tool { chat: "c".into(), id: "1".into(), title: "t".into(), detail: "d".into(), done, ok: true, about: String::new(), output: String::new() });
        }
        assert_eq!(s.items.len(), 1);
    }
}
