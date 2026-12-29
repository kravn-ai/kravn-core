//! Conectores: traducen el protocolo de cada programa a eventos comunes.

pub mod chat_only;
pub mod claude;
pub mod codex;

use std::path::PathBuf;

use anyhow::Result;
use kravn_protocol::{Attachment, Command, Decision, Event, Mode};
use tokio::sync::mpsc::UnboundedSender;

pub type Events = UnboundedSender<Event>;

/// Identificador con el que el programa retoma la conversación. Se comparte con quien la guarda.
pub type Session = std::sync::Arc<std::sync::Mutex<Option<String>>>;

#[derive(Debug, Clone, Default)]
pub struct Turn {
    pub chat: String,
    pub model: String,
    pub mode: Mode,
    pub cwd: PathBuf,
    pub text: String,
    pub effort: Option<String>,
    pub ultracode: bool,
    pub attachments: Vec<Attachment>,
    pub command: Option<Command>,
    /// Herramientas permitidas a un agente, con nombres de Claude Code.
    pub tools: Option<Vec<String>>,
    /// Para aplicar los permisos y hooks del proyecto en los programas que no los conocen.
    pub guard: Option<crate::guard::Guard>,
    /// Lo hablado antes, para cuando el programa no puede retomar su sesión.
    pub past: Option<String>,
    /// Sesión de otra conversación de la que esta es una copia.
    pub fork: Option<String>,
    /// Reglas, skills, MCP y memoria. Se entregan al abrir la conversación.
    pub context: crate::context::Context,
}

pub struct Changed {
    /// `false` si recién vale desde el próximo pedido.
    pub applied: bool,
    /// Los permisos pendientes que se aprobaron.
    pub settled: Vec<String>,
}

/// Aviso de que el cambio de permisos no llega a la respuesta en curso.
pub fn late(chat: &str) -> Event {
    let title = "Aviso: los permisos nuevos valen desde tu próximo mensaje. Para que valgan ya, detené la respuesta".into();
    Event::Tool { chat: chat.into(), id: format!("mode-{}", crate::peers::now()), title, detail: String::new(), done: true, ok: true, about: String::new(), output: String::new() }
}

/// La salida de un comando sin colores y, si es muy larga, solo el principio y el final.
pub fn clip(output: &str) -> String {
    const START: usize = 4_000;
    const END: usize = 8_000;
    let mut text = String::new();
    let mut parts = output.trim_end().split("\x1b[");
    text.push_str(parts.next().unwrap_or_default());
    for p in parts {
        text.push_str(p.trim_start_matches(|c: char| c.is_ascii_digit() || ";?".contains(c)).get(1..).unwrap_or_default());
    }
    let count = text.chars().count();
    if count <= START + END {
        return text;
    }
    let start: String = text.chars().take(START).collect();
    let end: String = text.chars().skip(count - END).collect();
    format!("{start}\n[…]\n{end}")
}

/// Una instancia atiende una sola conversación.
pub enum Provider {
    Codex(codex::Codex),
    Claude(claude::Claude),
    ChatOnly(chat_only::ChatOnly),
}

pub const COMPACTED: &str = "Resumir lo hablado";
pub const COMPACTED_DETAIL: &str = "Queda un resumen para liberar lugar. La conversación completa se sigue viendo acá.";

/// `/compact`: resumir lo hablado para liberar lugar.
pub fn is_compact(text: &str) -> bool {
    text.split_whitespace().next() == Some("/compact")
}

impl Provider {
    pub async fn send(&mut self, turn: Turn) -> Result<()> {
        match self {
            Provider::Codex(p) => p.send(turn).await,
            Provider::Claude(p) => p.send(turn).await,
            Provider::ChatOnly(_) if is_compact(&turn.text) => anyhow::bail!("Este modelo no puede resumir la conversación"),
            Provider::ChatOnly(p) => p.send(turn),
        }
    }

    /// Agrega un mensaje a la respuesta en curso. `false` si no hay ninguna que pueda leerlo.
    pub async fn steer(&mut self, text: &str) -> bool {
        match self {
            Provider::Codex(p) => p.steer(text).await,
            Provider::Claude(p) => p.steer(text),
            Provider::ChatOnly(_) => false,
        }
    }

    /// Un `id` desconocido no aprueba nada.
    pub fn decide(&mut self, id: &str, decision: Decision) -> Result<()> {
        match self {
            Provider::Codex(p) => p.decide(id, decision),
            Provider::Claude(p) => p.decide(id, decision),
            Provider::ChatOnly(_) => Ok(()),
        }
    }

    /// Cambia los permisos de la respuesta en curso. Lo que ya no hace falta preguntar queda aprobado.
    pub fn set_mode(&mut self, mode: Mode) -> Changed {
        match self {
            Provider::Codex(p) => p.set_mode(mode),
            Provider::Claude(p) => p.set_mode(mode),
            Provider::ChatOnly(_) => Changed { applied: true, settled: vec![] },
        }
    }

    /// `None`: el usuario no quiso contestar.
    pub fn answer(&mut self, id: &str, answers: Option<&[Vec<String>]>) -> Result<()> {
        match self {
            Provider::Codex(p) => p.answer(id, answers),
            Provider::Claude(p) => p.answer(id, answers),
            Provider::ChatOnly(_) => Ok(()),
        }
    }

    pub fn deny_all(&mut self) {
        match self {
            Provider::Codex(p) => p.deny_all(),
            Provider::Claude(p) => p.deny_all(),
            Provider::ChatOnly(_) => {}
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        self.deny_all();
        match self {
            Provider::Codex(p) => p.stop(),
            Provider::Claude(p) => p.stop(),
            Provider::ChatOnly(p) => p.stop(),
        }
    }
}
