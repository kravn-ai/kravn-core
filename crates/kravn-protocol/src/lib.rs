//! Mensajes que comparten el panel, la extensión y el núcleo.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    Claude,
    Codex,
    Antigravity,
    Ollama,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub provider: ProviderId,
    pub id: String,
    pub label: String,
    /// `false`: el modelo solo puede chatear, no usar herramientas.
    pub tools: bool,
    pub images: bool,
    /// Niveles de esfuerzo que informa el propio programa. Vacío: no se puede elegir.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// Admite el modo ultracode de Claude Code.
    pub ultracode: bool,
    /// Modelo local chico: suele fallar con skills y tareas de varios pasos.
    pub small: bool,
}

/// Comando o skill que se invoca escribiendo `/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub description: String,
    pub hint: String,
    /// Archivo con las instrucciones. Sin él, solo puede ejecutarlo su propio programa.
    pub path: Option<String>,
    /// Herramienta de la que viene, para mostrarla en el menú.
    pub source: String,
    /// El programa elegido no lo conoce: Kravn le entrega las instrucciones completas.
    pub inject: bool,
    /// Reparte el trabajo entre agentes con la herramienta Workflow: un modelo sin herramientas no puede.
    #[serde(default)]
    pub workflow: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Attachment {
    /// Archivo del disco; con `from` y `to`, solo esas líneas.
    /// `open`: Kravn lo agregó solo porque está abierto en el editor.
    File { path: String, from: Option<u32>, to: Option<u32>, #[serde(default)] open: bool },
    /// Imagen pegada, en base64.
    Image { name: String, media_type: String, data: String },
}

impl Attachment {
    /// Lo agregó el usuario. El archivo abierto en el editor lo agrega Kravn, y no se muestra en el mensaje.
    pub fn chosen(&self) -> bool {
        !matches!(self, Attachment::File { open: true, .. })
    }

    /// Cómo se nombra: el archivo sin su carpeta, con las líneas si son solo algunas.
    pub fn label(&self) -> String {
        match self {
            Attachment::File { path, from, to, .. } => {
                let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                if let (Some(f), Some(t)) = (from, to) { format!("{name}:{f}-{t}") } else { name.into() }
            }
            Attachment::Image { name, .. } => name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub provider: ProviderId,
    pub available: bool,
    pub reason: Option<String>,
    pub models: Vec<ModelInfo>,
    pub commands: Vec<Command>,
    /// Cuenta iniciada. `None`: falta el programa o no se pudo saber.
    #[serde(default)]
    pub account: Option<Account>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Ask,
    AcceptEdits,
    Plan,
    /// El propio programa decide qué es seguro y pregunta el resto.
    Auto,
    /// Edita y ejecuta todo sin preguntar, también fuera del proyecto.
    Bypass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    ListModels { cwd: String },
    FindFiles { cwd: String, query: String },
    Send {
        chat: String,
        provider: ProviderId,
        model: String,
        mode: Mode,
        effort: Option<String>,
        ultracode: bool,
        cwd: String,
        text: String,
        attachments: Vec<Attachment>,
        command: Option<Command>,
        /// Trabajar en una copia separada del proyecto.
        #[serde(default)]
        isolated: bool,
        /// Puede usar los programas de la computadora.
        #[serde(default)]
        computer: bool,
        /// El sitio que el usuario tiene adelante, si escribe desde el navegador.
        #[serde(default)]
        site: Option<String>,
    },
    /// La pantalla tiene abierta una conversación guardada: las demás del proyecto la pueden ver y escribirle.
    Ready { chat: String, provider: ProviderId, model: String, mode: Mode, effort: Option<String>, cwd: String, title: String },
    Decide { chat: String, permission: String, decision: Decision },
    Stop { chat: String },
    /// El usuario cambió los permisos: vale también para la respuesta en curso.
    Mode { chat: String, mode: Mode },
    /// Repite el último pedido, que no llegó al modelo porque faltaba iniciar sesión.
    Again { chat: String },
    SignIn { provider: ProviderId, #[serde(default)] console: bool },
    /// El código que muestra la página, para el programa que está esperando.
    SignInCode { provider: ProviderId, code: String },
    CancelSignIn { provider: ProviderId },
    /// Respuesta a `Event::Question`, una lista por pregunta. `None`: no quiso contestar.
    Answer { chat: String, question: String, answers: Option<Vec<Vec<String>>> },
    /// Deshace los cambios de un pedido en esos archivos, o los vuelve a aplicar.
    Restore { cwd: String, chat: String, before: String, after: String, paths: Vec<String>, undo: bool },
    /// Pide el contenido anterior de un archivo, para compararlo en el editor.
    ShowChange { cwd: String, chat: String, before: String, path: String, #[serde(default)] id: String },
    Close { chat: String },
    /// Conversaciones guardadas del proyecto.
    ListChats { cwd: String },
    OpenChat { cwd: String, chat: String },
    DeleteChat { cwd: String, chat: String },
    /// Cambia solo lo que trae.
    EditChat { cwd: String, chat: String, title: Option<String>, group: Option<String>, archived: Option<bool> },
    /// Abre una copia de la conversación, con otro nombre, para seguir por otro camino.
    ForkChat { cwd: String, chat: String, new: String },
    /// Pregunta sobre lo hablado, sin que quede en la conversación. `id` empieza con `ASIDE`.
    Aside { cwd: String, chat: String, id: String, provider: ProviderId, model: String, effort: Option<String>, text: String },
    /// Sesiones de Claude Code y de Codex de este proyecto, hechas fuera de Kravn.
    ListOutside { cwd: String },
    /// Trae una como conversación de Kravn. La original no cambia.
    Import { cwd: String, provider: ProviderId, id: String, new: String },
    /// Busca en lo que se dijo en las conversaciones guardadas.
    SearchChats { cwd: String, query: String },
    /// Las otras sesiones abiertas en el proyecto. `chat`: la que pregunta.
    ListSessions { cwd: String, chat: String },
    /// Lo consumido de cada plan pago. Contesta con un `Plan` por programa.
    ListPlans,
    /// Termina con la copia separada: lleva sus cambios al proyecto o los descarta.
    Merge { cwd: String, chat: String, discard: bool },
    /// Se cerró el editor: terminar lo que esté en curso y salir.
    Detach,
}

/// Con esto empiezan las conversaciones que no se guardan en la lista.
pub const ASIDE: &str = "aside-";

/// Una conversación que contiene lo buscado y el texto de alrededor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub chat: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInfo {
    pub id: String,
    pub title: String,
    pub provider: ProviderId,
    pub model: String,
    /// Segundos desde 1970.
    pub updated: u64,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub archived: bool,
}

/// Una sesión abierta en el proyecto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Open {
    /// `None`: es de Claude Code, fuera de Kravn.
    pub chat: Option<String>,
    pub name: String,
    pub model: String,
    pub busy: bool,
    /// Su último pedido.
    pub task: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// Desde la carpeta del proyecto.
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

/// Cómo quedaría un archivo si se aprueba el permiso.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposed {
    pub path: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub header: String,
    pub text: String,
    pub options: Vec<Choice>,
    pub multiple: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub text: String,
    pub status: TaskStatus,
}

/// Cómo terminó un pedido.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    /// Lo frenó el usuario.
    Stopped,
    Failed,
}

/// Una parte del plan pago que se renueva cada cierto tiempo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub name: String,
    pub percent: u32,
    /// Segundos desde 1970.
    pub resets: Option<u64>,
}

/// El plan pago de una cuenta y lo consumido. Sin límites ni `reason`: paga por lo que usa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub provider: ProviderId,
    pub name: Option<String>,
    pub limits: Vec<Limit>,
    /// Lo que se paga aparte del plan: qué es y cuánto.
    pub extra: Option<(String, String)>,
    /// Por qué no se pudo saber.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Deja el texto listo para enviar.
    Write { text: String },
    Send { text: String },
    /// Contesta el permiso que se está mirando.
    Decide { permission: String, decision: Decision },
    New,
    Focus,
    /// Todos los cambios de la conversación.
    Review,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub signed: bool,
    /// Cuándo hay que volver a iniciar sesión, si se sabe.
    pub expires: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignInStep {
    /// Falta terminar en el navegador. `url`: por si no se abrió solo.
    Waiting { url: Option<String> },
    Done,
    Failed { message: String },
}

/// Una parte de una conversación guardada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outside {
    pub provider: ProviderId,
    pub id: String,
    pub title: String,
    pub updated: u64,
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// `at`: segundos desde 1970. Falta en las conversaciones viejas.
    /// `attachments`: lo que el usuario adjuntó, con las imágenes adentro, para volver a verlo.
    User { text: String, #[serde(default)] at: Option<u64>, #[serde(default, skip_serializing_if = "Vec::is_empty")] attachments: Vec<Attachment> },
    Event { event: Event },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Llega uno por proveedor, a medida que responde.
    Provider { status: ProviderStatus },
    /// Skills y comandos que hay en disco, de todas las herramientas.
    Skills { commands: Vec<Command> },
    Files { query: String, paths: Vec<String> },
    Chats { chats: Vec<ChatInfo> },
    Sessions { sessions: Vec<Open> },
    Found { query: String, hits: Vec<Hit> },
    Outside { sessions: Vec<Outside> },
    /// El modelo no contestó porque falta iniciar sesión.
    SignedOut { chat: String, provider: ProviderId },
    SignIn { provider: ProviderId, step: SignInStep },
    /// La extensión la abre en una pestaña nueva.
    Imported { chat: String },
    /// Un permiso o una pregunta que ya no hace falta contestar.
    Settled { chat: String, id: String },
    /// Lo que el usuario podría querer pedir ahora.
    Suggestion { chat: String, text: String },
    /// Lo que escribió otra conversación del proyecto.
    Message { chat: String, from: String, model: String, text: String },
    /// Empezó a trabajar sin que el usuario escribiera.
    Started { chat: String },
    /// Respuesta a `OpenChat`.
    History { chat: String, provider: ProviderId, model: String, entries: Vec<Entry>, #[serde(default)] title: String,
        /// Sigue trabajando desde antes de cerrar el editor.
        #[serde(default)] running: bool, #[serde(default)] isolated: bool },
    /// El usuario escribió en esta conversación desde otra pantalla.
    Asked { chat: String, text: String, provider: ProviderId, model: String, mode: Mode, #[serde(default)] attachments: Vec<Attachment> },
    /// Los permisos con los que trabaja, elegidos desde otra pantalla.
    Moded { chat: String, mode: Option<Mode> },
    /// Qué proceso hace el trabajo de esta pantalla.
    Connected { worker: u32 },
    /// Empezó o terminó de trabajar en una copia separada.
    Isolated { chat: String, on: bool },
    /// Archivos que el usuario eligió en el diálogo del editor.
    Attach { paths: Vec<String>, #[serde(default)] from: Option<u32>, #[serde(default)] to: Option<u32> },
    /// Archivo y selección activos en el editor.
    Editor { path: Option<String>, from: Option<u32>, to: Option<u32> },
    Text { chat: String, delta: String },
    Thinking { chat: String, delta: String },
    /// `about`: para qué es, dicho por el modelo. `output`: lo que devolvió un comando, o por qué falló.
    Tool {
        chat: String, id: String, title: String, detail: String, done: bool, ok: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        about: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        output: String,
    },
    Permission { chat: String, id: String, title: String, detail: String, #[serde(default)] files: Vec<Proposed> },
    Question { chat: String, id: String, questions: Vec<Question> },
    /// La lista completa, cada vez que cambia.
    Tasks { chat: String, tasks: Vec<Task> },
    /// Lugar ocupado de la memoria del modelo.
    Usage { chat: String, used: u64, window: u64 },
    Limits { provider: ProviderId, limits: Vec<Limit> },
    Plan { plan: Plan },
    /// Archivos que cambiaron en un pedido. `before` y `after` identifican las copias.
    Changes { chat: String, before: String, after: String, files: Vec<Change> },
    /// `kept`: los que no se tocaron y por qué.
    Restored { chat: String, before: String, after: String, paths: Vec<String>, undone: bool, kept: Vec<String> },
    /// Respuesta a `ShowChange`, con el mismo `id`. La atiende el editor.
    Diff { id: String, path: String, before: String },
    /// Algo que el usuario pidió desde el editor.
    Editing { action: Action },
    Error { chat: Option<String>, message: String },
    /// Cierre de un pedido, para mostrarlo al final. Llega justo antes de `Done`.
    Ended { chat: String, outcome: Outcome, seconds: u64 },
    Done { chat: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_uses_snake_case_tag() {
        assert_eq!(serde_json::to_string(&Request::ListModels { cwd: "/a".into() }).unwrap(), r#"{"type":"list_models","cwd":"/a"}"#);
    }

    #[test]
    fn event_round_trip() {
        let e = Event::Permission { chat: "c".into(), id: "1".into(), title: "Ejecutar".into(), detail: "ls ñ".into(), files: vec![] };
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e);
    }
}
