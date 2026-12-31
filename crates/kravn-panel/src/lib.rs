//! Panel de Kravn Code.

pub mod compose;
pub mod markdown;
pub mod state;

use kravn_say::{self as say, say};
use std::cell::RefCell;

use compose::Trigger;
use kravn_protocol::{ASIDE, Account, Action, Attachment, ChatInfo, Command, Decision, Event, Hit, Mode, ModelInfo, Open, Outcome, Outside, Plan, ProviderId, ProviderStatus, Request, SignInStep, TaskStatus};
use leptos::prelude::*;
use state::{Asked, Body, ChatState, Item, Kind};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = kravnPost)]
    fn post(json: &str);
    /// Preferencias que el editor recuerda entre sesiones.
    #[wasm_bindgen(js_name = kravnLoad)]
    fn load(key: &str) -> Option<String>;
    #[wasm_bindgen(js_name = kravnSave)]
    fn save(key: &str, value: &str);
}

thread_local! {
    static ON_EVENT: RefCell<Option<Box<dyn Fn(Event)>>> = const { RefCell::new(None) };
}

/// La extensión entrega por acá cada evento del núcleo.
#[wasm_bindgen]
pub fn receive(json: &str) {
    if let Ok(e) = serde_json::from_str(json) {
        ON_EVENT.with(|f| {
            if let Some(f) = f.borrow().as_ref() {
                f(e)
            }
        });
    }
}

thread_local! {
    static ON_IMAGE: RefCell<Option<Box<dyn Fn(Attachment)>>> = const { RefCell::new(None) };
}

/// Imagen pegada o soltada en el panel.
#[wasm_bindgen]
pub fn receive_image(name: String, media_type: String, data: String) {
    ON_IMAGE.with(|f| {
        if let Some(f) = f.borrow().as_ref() {
            f(Attachment::Image { name, media_type, data })
        }
    });
}

#[wasm_bindgen]
pub fn start() {
    say::choose(load("language").as_deref().unwrap_or("es"), load("texts").as_deref().unwrap_or("{}"));
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

fn request(r: &Request) {
    if let Ok(json) = serde_json::to_string(r) {
        post(&json);
    }
}

fn provider_name(p: ProviderId) -> &'static str {
    match p {
        ProviderId::Claude => "Claude Code",
        ProviderId::Codex => "Codex",
        ProviderId::Antigravity => "Google Antigravity",
        ProviderId::Ollama => "Ollama · local",
    }
}

fn parse_mode(s: &str) -> Mode {
    match s {
        "accept" => Mode::AcceptEdits,
        "plan" => Mode::Plan,
        "auto" => Mode::Auto,
        "bypass" => Mode::Bypass,
        _ => Mode::Ask,
    }
}

fn effort_name(e: &str) -> String {
    match e {
        "minimal" => say("Mínimo"),
        "low" => say("Bajo"),
        "medium" => say("Medio"),
        "high" => say("Alto"),
        "xhigh" => say("Muy alto"),
        "max" => say("Máximo"),
        "ultra" => "Ultra".into(),
        other => other.into(),
    }
}

fn model_key(m: &ModelInfo) -> String {
    format!("{:?}|{}", m.provider, m.id)
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).into()
}

/// El mismo archivo, como si el usuario lo hubiera elegido a mano.
fn chosen(a: &Attachment) -> Attachment {
    match a.clone() {
        Attachment::File { path, from, to, .. } => Attachment::File { path, from, to, open: false },
        other => other,
    }
}

/// Opción del menú de sugerencias.
#[derive(Clone, PartialEq)]
struct Hint {
    title: String,
    detail: String,
    /// Herramienta de la que viene, si no es la del modelo elegido.
    tag: String,
    /// Texto con el que queda el mensaje al elegirla.
    result: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Agents,
    Add,
    Model,
    Mode,
    Plans,
    Usage,
}

const MODES: [(Mode, &str, &str, &str, &str); 5] = [
    (Mode::Ask, "ask", "Pedir permiso", "Pregunta antes de editar o ejecutar", icon::HAND),
    (Mode::AcceptEdits, "accept", "Aceptar ediciones", "Edita archivos del proyecto sin preguntar", icon::CODE),
    (Mode::Plan, "plan", "Planificar", "Lee el proyecto y propone un plan sin cambiar nada", icon::PLAN),
    (Mode::Auto, "auto", "Automático", "Hace lo seguro sin preguntar y consulta el resto. Con un modelo local, igual que Aceptar ediciones", icon::AUTO),
    (Mode::Bypass, "bypass", "Sin permisos", "Edita y ejecuta todo sin preguntar, también fuera del proyecto", icon::BOLT),
];

/// Íconos propios, de trazo, que toman el color del texto.
mod icon {
    macro_rules! svg {
        ($d:literal) => {
            concat!(r#"<svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d=""#, $d, r#""/></svg>"#)
        };
    }
    pub const PLUS: &str = svg!("M8 3v10M3 8h10");
    pub const AGENTS: &str = svg!("M8 5.500V3M5.500 8.500h.01M10.500 8.500h.01M3 5.500h10v6.500H3zM1.500 8v2M14.500 8v2");
    pub const MONEY: &str = svg!("M8 2v12M11 5.200C11 4.100 9.700 3.500 8 3.500S5 4.200 5 5.700 6.300 7.700 8 8s3 .8 3 2.300-1.300 2.200-3 2.200-3-.6-3-1.700");
    pub const UP: &str = svg!("M8 13V3M4 7l4-4 4 4");
    pub const STOP: &str = svg!("M5 5h6v6H5z");
    pub const HAND: &str = svg!("M5 8.5V4a1 1 0 0 1 2 0v3.5V3a1 1 0 0 1 2 0v4.5V4a1 1 0 0 1 2 0v5.5c0 2.5-1.5 4-3.7 4-1.8 0-2.7-.8-3.6-2.4L2.6 9a.9.9 0 0 1 1.5-1L5 9");
    pub const CODE: &str = svg!("M5.5 4 2 8l3.5 4M10.500 4 14 8l-3.500 4");
    pub const PLAN: &str = svg!("M6 4h7M6 8h7M6 12h7M3 4h.01M3 8h.01M3 12h.01");
    pub const FILE: &str = svg!("M9 2H4.500a.5.5 0 0 0-.5.5v11a.5.5 0 0 0 .5.5h7a.5.5 0 0 0 .5-.5V5L9 2Zm0 0v3h3");
    pub const BOLT: &str = svg!("M9 2 3.5 9H8l-1 5 5.500-7H8l1-5Z");
    pub const AUTO: &str = svg!("M8 2l1.400 4.600L14 8l-4.600 1.400L8 14l-1.400-4.600L2 8l4.600-1.400L8 2Z");
    pub const MORE: &str = svg!("M3.500 8h.01M8 8h.01M12.500 8h.01");
    pub const UNDO: &str = svg!("M5.500 3 2.500 6l3 3M2.500 6H10a3.500 3.500 0 0 1 0 7H7");
    pub const REDO: &str = svg!("M10.500 3l3 3-3 3M13.500 6H6a3.500 3.500 0 0 0 0 7h3");
    pub const SCREEN: &str = svg!("M2.500 3h11v7.500h-11zM6 13.500h4M8 10.500v3");
    pub const BRANCH: &str = svg!("M5 4.500v7M5 4.500a1.300 1.300 0 1 0 0-.01M5 11.500a1.300 1.300 0 1 1 0 .01M11 4.500a1.300 1.300 0 1 0 0-.01M11 4.500C11 8 5 7 5 11.500");
    pub const COMMAND: &str = svg!("M3 4.500 6.500 8 3 11.500M8.500 11.500H13");
    pub const EYE: &str = svg!("M1.500 8S4 3.500 8 3.500 14.500 8 14.500 8 12 12.500 8 12.500 1.500 8 1.500 8ZM8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4Z");
    pub const CLOSE: &str = svg!("M4 4l8 8M12 4l-8 8");
    pub const CHAT: &str = svg!("M3 3.500h10v7H7.500L4.500 13v-2.500H3v-7Z");
    pub const CHECK: &str = svg!("M3.500 8.500 6.500 11.500 12.500 5");
    pub const REFRESH: &str = svg!("M13 8a5 5 0 1 1-1.500-3.500M13 2.500V5h-2.500");
    pub const CLOCK: &str = svg!("M8 4.500V8l2.500 1.500M14 8A6 6 0 1 1 2 8a6 6 0 0 1 12 0Z");
    pub const TRASH: &str = svg!("M3 4.500h10M6.500 4.500V3h3v1.500M4.500 4.500l.5 8.500h6l.5-8.500");
    pub const DOWN: &str = svg!("M5 6.500 8 9.500l3-3");
}

const LOGO: &str = include_str!("../../../web/kravn.svg");
const NEW_CHAT: &str = "nueva";
const RESUME: &str = "resume";
const IMPORT: &str = "import";
// Va con cualquier modelo: el panel le pone el nombre a la conversación, no el programa del modelo.
const RENAME: &str = "rename";

const GUESS: &str = "Sin usar herramientas: escribí el próximo mensaje que el usuario probablemente te mande, en su idioma y con su estilo, en menos de 12 palabras. Respondé solo con ese mensaje, sin comillas. Si no hay uno claro, respondé NADA.";

/// Una opción de la configuración del editor.
fn on(key: &str) -> bool {
    load(key).is_some_and(|v| !v.is_empty())
}

/// Un chat sin proyecto: en la app o en el navegador. No ofrece lo que es de archivos.
fn folderless() -> bool {
    on("folderless")
}

/// Sin proyecto, qué reglas recibió el modelo no le dice nada al usuario.
fn shown(items: &[Item]) -> std::borrow::Cow<'_, [Item]> {
    if !folderless() {
        return items.into();
    }
    items.iter().filter(|i| !matches!(&i.body, Body::Tool { title, .. } if title.starts_with("Contexto: "))).cloned().collect::<Vec<_>>().into()
}

fn drop_aside(id: String) {
    request(&Request::Close { chat: id.clone() });
    request(&Request::DeleteChat { cwd: String::new(), chat: id });
}

/// Único entre ventanas y días: es el nombre con el que se guarda.
fn new_id() -> String {
    format!("{}-{}", js_sys::Date::now() as u64, (js_sys::Math::random() * 1e9) as u32)
}

fn now() -> u64 {
    (js_sys::Date::now() / 1000.0) as u64
}

fn local(at: u64) -> js_sys::Date {
    js_sys::Date::new(&JsValue::from_f64(at as f64 * 1000.0))
}

fn clock(at: u64) -> String {
    let d = local(at);
    format!("{:02}:{:02}", d.get_hours(), d.get_minutes())
}

fn day_name(at: Option<u64>) -> String {
    at.map_or(String::new(), |at| date(at, &[("weekday", "long"), ("day", "numeric"), ("month", "long")]))
}

fn date(at: u64, parts: &[(&str, &str)]) -> String {
    let options = js_sys::Object::new();
    for (k, v) in parts {
        let _ = js_sys::Reflect::set(&options, &(*k).into(), &(*v).into());
    }
    local(at).to_locale_date_string(say::tag(), &options).into()
}

/// Con qué cuenta se entra, que no siempre se llama como el programa.
fn account_name(p: ProviderId) -> &'static str {
    match p {
        ProviderId::Claude => "Claude",
        ProviderId::Codex => "ChatGPT",
        ProviderId::Antigravity => "Google Antigravity",
        ProviderId::Ollama => "Ollama",
    }
}

/// Lo elegido con el mouse dentro de una respuesta.
fn picked_text() -> Option<String> {
    let s = window().get_selection().ok()??;
    let inside = s.anchor_node()?.parent_element()?.closest(".md").ok()?.is_some();
    let text = String::from(s.to_string());
    (inside && !text.trim().is_empty()).then(|| text.trim().to_string())
}

/// Lleva la conversación al mensaje anterior o siguiente del usuario.
fn jump(log: &web_sys::HtmlElement, forward: bool) {
    let top = log.get_bounding_client_rect().top();
    let Ok(all) = log.query_selector_all(".user:not(.peer)") else { return };
    let places: Vec<f64> = (0..all.length()).filter_map(|i| Some(all.item(i)?.unchecked_into::<web_sys::Element>().get_bounding_client_rect().top() - top)).collect();
    let to = if forward { places.iter().find(|p| **p > 20.0) } else { places.iter().rev().find(|p| **p < -1.0) };
    match to {
        Some(p) => log.set_scroll_top(log.scroll_top() + *p as i32 - 10),
        None if forward => log.set_scroll_top(log.scroll_height()),
        None => log.set_scroll_top(0),
    }
}

fn flag(value: bool) -> String {
    if value { "si".into() } else { String::new() }
}

/// La extensión lo usa para el título de la pestaña.
fn set_title(text: &str) {
    post(&serde_json::json!({"type": "title", "text": text}).to_string());
}

#[component]
fn App() -> impl IntoView {
    let chat = RwSignal::new(new_id());
    let chat_id = move || chat.get_untracked();
    // Conversaciones guardadas; `None` si la lista está cerrada.
    let saved_chats = RwSignal::new(None::<Vec<ChatInfo>>);
    let chat_filter = RwSignal::new(String::new());
    let deleting = RwSignal::new(None::<String>);
    // Conversación de la lista con sus opciones abiertas.
    let editing = RwSignal::new(None::<String>);
    let archived = RwSignal::new(false);
    // Lo encontrado dentro de las conversaciones, y qué se buscó.
    let hits = RwSignal::new((String::new(), Vec::<Hit>::new()));
    // Vista sin pasos y cuáles se abrieron a mano.
    // `Some(None)`: se están buscando.
    let outside = RwSignal::new(None::<Option<Vec<Outside>>>);
    let brought = RwSignal::new(Vec::<String>::new());
    let signing = RwSignal::new(None::<(ProviderId, SignInStep)>);
    // Cuál es el pedido de inicio de sesión en curso, y si ya contestó algo.
    let sign_try = StoredValue::new((0u32, false));
    // El último pedido no llegó al modelo: se repite solo al iniciar sesión.
    let blocked = RwSignal::new(None::<(String, ProviderId)>);
    let snoozed = RwSignal::new(load("snoozed").and_then(|v| v.parse::<u64>().ok()));
    let code = RwSignal::new(String::new());
    let compact = RwSignal::new(load("compact").is_none_or(|v| !v.is_empty()));
    let unfolded = RwSignal::new(std::collections::HashSet::<usize>::new());
    // Los pasos abiertos. Al llegar otro se redibujan juntos y tienen que quedar como estaban.
    let opened = RwSignal::new(std::collections::HashSet::<usize>::new());
    let offset = -(js_sys::Date::new_0().get_timezone_offset() as i64) * 60;
    let suggestion = RwSignal::new(None::<String>);
    // Pregunta aparte: su conversación, el texto sobre el que se pregunta y lo hablado.
    let aside = RwSignal::new(None::<String>);
    let quote = RwSignal::new(String::new());
    let aside_state = RwSignal::new(ChatState::default());
    let aside_draft = RwSignal::new(String::new());
    let picked = RwSignal::new(None::<(String, i32, i32)>);
    // La que se usa para que GPT sugiera el próximo mensaje. Claude lo hace solo.
    let guess = RwSignal::new(None::<(String, String)>);
    let plans = RwSignal::new(Vec::<Plan>::new());
    let isolate = RwSignal::new(on("isolate") && !folderless());
    // No se guarda: cada conversación empieza sin usar la computadora.
    let computer = RwSignal::new(false);
    let discarding = RwSignal::new(false);
    // Modelo de una conversación reabierta que todavía no apareció entre los disponibles.
    let wanted_model = RwSignal::new(None::<(ProviderId, String)>);
    let state = RwSignal::new(ChatState::default());
    let providers = RwSignal::new(Vec::<ProviderStatus>::new());
    let disk = RwSignal::new(Vec::<Command>::new());
    let model = RwSignal::new(None::<ModelInfo>);
    let mode = RwSignal::new(Mode::Ask);
    let effort = RwSignal::new(None::<String>);
    let ultracode = RwSignal::new(false);
    let draft = RwSignal::new(String::new());
    let attached = RwSignal::new(Vec::<Attachment>::new());
    let editor = RwSignal::new(None::<Attachment>);
    let use_editor = RwSignal::new(true);
    let files = RwSignal::new(Vec::<String>::new());
    let selected = RwSignal::new(0usize);
    let dismissed = RwSignal::new(false);
    let menu = RwSignal::new(None::<Menu>);
    // Las otras sesiones abiertas en el proyecto.
    let sessions = RwSignal::new(None::<Vec<Open>>);
    let toggle = move |m: Menu| menu.update(|c| *c = if *c == Some(m) { None } else { Some(m) });
    let log = NodeRef::<leptos::html::Div>::new();
    let input = NodeRef::<leptos::html::Textarea>::new();
    // La imagen adjunta que se está viendo ampliada: nombre y contenido.
    let zoomed = RwSignal::new(None::<(String, String)>);
    let zoom = NodeRef::<leptos::html::Dialog>::new();

    let refresh = move || {
        providers.set(vec![]);
        request(&Request::ListModels { cwd: String::new() });
    };
    // Elegido por Kravn: cede el lugar si aparece uno mejor.
    let guessed = StoredValue::new(false);
    let pick_model = move |m: ModelInfo| {
        guessed.set_value(false);
        // Cada modelo tiene sus niveles: se conserva el elegido solo si existe en el nuevo.
        effort.update(|e| {
            if !e.as_ref().is_some_and(|e| m.efforts.contains(e)) {
                *e = None;
            }
        });
        if !m.ultracode {
            ultracode.set(false);
        }
        model.set(Some(m));
    };
    let add = move |a: Attachment| attached.update(|v| if !v.contains(&a) { v.push(a) });

    ON_IMAGE.with(|f| *f.borrow_mut() = Some(Box::new(add)));
    let doing = RwSignal::new(None::<Action>);
    ON_EVENT.with(|f| {
        *f.borrow_mut() = Some(Box::new(move |e| {
            let owner = match &e {
                Event::Provider { status } => {
                    providers.update(|all| {
                        all.retain(|p| p.provider != status.provider);
                        all.push(status.clone());
                        all.sort_by_key(|p| p.provider as u8);
                    });
                    if let Some((_, key)) = wanted_model.get_untracked().filter(|(p, _)| *p == status.provider) {
                        // Si ese modelo ya no está, otro del mismo proveedor puede seguir la conversación.
                        let found = status.models.iter().find(|m| model_key(m) == key).or(status.models.first());
                        if let Some(m) = found {
                            wanted_model.set(None);
                            pick_model(m.clone());
                        }
                        return;
                    }
                    if wanted_model.with_untracked(Option::is_some) {
                        return;
                    }
                    let saved = load("model");
                    let current = model.get_untracked();
                    // Los proveedores contestan en cualquier orden: vale el de la lista, no el más rápido.
                    let better = guessed.get_value() && state.with_untracked(|s| s.items.is_empty()) && current.as_ref().is_some_and(|m| (status.provider as u8) < m.provider as u8);
                    let wanted = current.filter(|_| !better).map(|m| model_key(&m)).or(saved.clone());
                    let found = status.models.iter().find(|m| Some(model_key(m)) == wanted);
                    // Sin preferencia guardada, el primero que aparezca y se pueda usar.
                    let usable = !status.account.as_ref().is_some_and(|a| !a.signed);
                    if let Some(m) = found.or(status.models.first().filter(|_| usable && wanted.is_none())) {
                        pick_model(m.clone());
                        guessed.set_value(wanted.is_none());
                    }
                    return;
                }
                Event::Skills { commands } => {
                    disk.set(commands.clone());
                    return;
                }
                Event::Files { query, paths } => {
                    if matches!(draft.with_untracked(|d| compose::trigger(d)), Some(Trigger::File(q, _)) if q == *query) {
                        files.set(paths.clone());
                        selected.set(0);
                    }
                    return;
                }
                Event::Outside { sessions } => return outside.update(|o| if o.is_some() { *o = Some(Some(sessions.clone())) }),
                Event::Imported { .. } => return,
                Event::SignedOut { chat: id, provider } => {
                    if *id == chat_id() {
                        blocked.set(Some((id.clone(), *provider)));
                    }
                    providers.update(|all| all.iter_mut().filter(|p| p.provider == *provider).for_each(|p| p.account = Some(Account { signed: false, expires: None })));
                    return;
                }
                Event::SignIn { provider, step } => {
                    sign_try.update_value(|t| t.1 = true);
                    if *step == SignInStep::Done {
                        providers.update(|all| all.iter_mut().filter(|p| p.provider == *provider).for_each(|p| p.account = Some(Account { signed: true, expires: None })));
                        signing.set(None);
                        plans.update(|all| all.retain(|p| p.provider != *provider));
                        // Con otra cuenta hay que abrir los programas de nuevo, salvo que haya un pedido por repetir.
                        if blocked.with_untracked(Option::is_none) {
                            post(r#"{"type":"restart"}"#);
                        }
                        request(&Request::ListModels { cwd: String::new() });
                    } else if signing.with_untracked(|s| s.is_some()) {
                        signing.set(Some((*provider, step.clone())));
                    }
                    return;
                }
                Event::Found { query, hits: found } => return hits.set((query.clone(), found.clone())),
                Event::Suggestion { chat, text } => {
                    if *chat == chat_id() && state.with_untracked(|s| !s.busy) {
                        suggestion.set(Some(text.clone()));
                    }
                    return;
                }
                Event::Sessions { sessions: all } => return sessions.set(Some(all.clone())),
                Event::Chats { chats } => {
                    saved_chats.update(|s| if s.is_some() { *s = Some(chats.clone()) });
                    return;
                }
                Event::History { chat: id, provider, model: name, entries, title, running, isolated } => {
                    let mut new = ChatState::restore(entries.clone());
                    (new.busy, new.isolated) = (*running, *isolated);
                    // Desde ahora las otras sesiones del proyecto la ven, aunque todavía no se haya escrito nada.
                    let join = (!*running && !entries.is_empty()).then(|| Request::Ready { chat: id.clone(), provider: *provider, model: name.clone(), mode: mode.get_untracked(), effort: effort.get_untracked(), cwd: String::new(), title: title.clone() });
                    let join = move || if let Some(r) = &join { request(r) };
                    if *id == chat_id() {
                        // Avance de una que sigue en segundo plano.
                        state.set(new);
                        return join();
                    }
                    // Recién ahora: si la otra no se podía abrir, esta sigue como estaba.
                    request(&Request::Close { chat: chat_id() });
                    // Recién traída de otro programa: propone guardar lo que quedó solo en la charla.
                    let whole = match new.items.last().map(|i| &i.body) {
                        Some(Body::Tool { id, detail, .. }) if id == "import" => Some(detail.clone()),
                        _ => None,
                    };
                    chat.set(id.clone());
                    save("chat", id);
                    state.set(new);
                    set_title(title);
                    join();
                    let key = format!("{provider:?}|{name}");
                    let found = providers.with_untracked(|p| {
                        let own = p.iter().find(|p| p.provider == *provider)?;
                        own.models.iter().find(|m| model_key(m) == key).or(own.models.first()).cloned()
                    });
                    match found {
                        Some(m) => pick_model(m),
                        None => {
                            model.set(None);
                            wanted_model.set(Some((*provider, key)));
                        }
                    }
                    request_animation_frame(move || {
                        if let Some(el) = log.get_untracked() {
                            el.set_scroll_top(el.scroll_height());
                        }
                        // Después de lo que se limpia al cambiar de conversación.
                        if let Some(w) = whole {
                            suggestion.set(Some(say(&format!("Guardá en la memoria del proyecto lo importante de esta charla que no esté ya en los markdown: decisiones, motivos, pendientes. La charla completa está en {}", w))));
                        }
                    });
                    return;
                }
                Event::Attach { paths, from, to } => {
                    paths.iter().for_each(|p| add(Attachment::File { path: p.clone(), from: *from, to: *to, open: false }));
                    return;
                }
                Event::Limits { provider, limits: new } => {
                    plans.update(|all| match all.iter_mut().find(|p| p.provider == *provider) {
                        Some(p) => (p.limits, p.reason) = (new.clone(), None),
                        None => all.push(Plan { provider: *provider, name: None, limits: new.clone(), extra: None, reason: None }),
                    });
                    return;
                }
                Event::Plan { plan } => {
                    plans.update(|all| {
                        all.retain(|p| p.provider != plan.provider);
                        all.push(plan.clone());
                    });
                    return;
                }
                Event::Connected { .. } => return,
                Event::Moded { chat, mode: new } => {
                    if let Some(new) = new.filter(|_| *chat == chat_id()) {
                        mode.set(new);
                    }
                    return;
                }
                Event::Asked { chat: id, provider, model: name, mode: new, .. } => {
                    if *id == chat_id() {
                        mode.set(*new);
                        suggestion.set(None);
                        let found = providers.with_untracked(|p| p.iter().find(|p| p.provider == *provider)?.models.iter().find(|m| m.id == *name).cloned());
                        found.into_iter().for_each(pick_model);
                    }
                    Some(id.clone())
                }
                Event::Editing { action } => return doing.set(Some(action.clone())),
                Event::Diff { .. } => return,
                Event::Editor { path, from, to } => {
                    editor.set(path.clone().map(|path| Attachment::File { path, from: *from, to: *to, open: true }));
                    return;
                }
                Event::Error { chat, .. } => chat.clone(),
                Event::Text { chat, .. } | Event::Thinking { chat, .. } | Event::Tool { chat, .. } | Event::Permission { chat, .. } | Event::Message { chat, .. } | Event::Question { chat, .. } | Event::Tasks { chat, .. } | Event::Usage { chat, .. } | Event::Changes { chat, .. } | Event::Restored { chat, .. } | Event::Isolated { chat, .. } | Event::Settled { chat, .. } | Event::Started { chat } | Event::Ended { chat, .. } | Event::Done { chat } => Some(chat.clone()),
            };
            if let Some(id) = owner.as_ref().filter(|c| c.starts_with(ASIDE)) {
                if aside.with_untracked(|a| a.as_ref() == Some(id)) {
                    aside_state.update(|s| s.apply(e));
                } else if let Some((_, mut text)) = guess.get_untracked().filter(|(g, _)| g == id) {
                    match e {
                        Event::Text { delta, .. } => {
                            text.push_str(&delta);
                            guess.set(Some((id.clone(), text)));
                        }
                        Event::Done { .. } => {
                            guess.set(None);
                            drop_aside(id.clone());
                            let text = text.trim();
                            if !text.is_empty() && text != "NADA" && !text.contains('\n') && state.with_untracked(|s| !s.busy) {
                                suggestion.set(Some(text.into()));
                            }
                        }
                        _ => {}
                    }
                }
                return;
            }
            let ended = matches!(e, Event::Done { .. }) && owner.as_ref() == Some(&chat_id());
            // Lo que llega tarde de una conversación cerrada se descarta.
            if owner.is_none_or(|c| c == chat_id()) {
                state.update(|s| s.apply(e));
            }
            let answered = state.with_untracked(|s| s.items.iter().rev().find(|i| !matches!(i.body, Body::Changes { .. } | Body::Ended(..))).is_some_and(|i| matches!(i.body, Body::Assistant(_))));
            if let Some(m) = model.get_untracked().filter(|m| ended && answered && m.provider == ProviderId::Codex && on("suggestions") && !document().hidden()) {
                let id = format!("{ASIDE}{}", new_id());
                guess.set(Some((id.clone(), String::new())));
                request(&Request::Aside { cwd: String::new(), chat: chat_id(), id, provider: m.provider, model: m.id, effort: m.efforts.iter().find(|e| *e == "low").cloned(), text: GUESS.into() });
            }
        }))
    });
    mode.set(load("mode").map_or(Mode::Ask, |m| parse_mode(&m)));
    effort.set(load("effort").filter(|e| !e.is_empty()));
    refresh();
    // Al abrir el editor, seguir donde se había quedado.
    if let Some(id) = load("chat").filter(|c| !c.is_empty()) {
        request(&Request::OpenChat { cwd: String::new(), chat: id });
    }

    // Seguir la respuesta, salvo que el usuario haya subido a leer. No alcanza con mirar cuánto falta para el
    // final: un texto largo o la lista de tareas lo alejan de golpe sin que nadie haya subido.
    let following = StoredValue::new(true);
    let last_top = StoredValue::new(0);
    let follow = move || {
        if let Some(el) = log.get_untracked().filter(|_| following.get_value()) {
            el.set_scroll_top(el.scroll_height());
        }
    };
    let scrolled = move || {
        let Some(el) = log.get_untracked() else { return };
        let top = el.scroll_top();
        if el.scroll_height() - top - el.client_height() < 40 {
            following.set_value(true);
        } else if top < last_top.get_value() {
            following.set_value(false);
        }
        last_top.set_value(top);
    };
    Effect::new(move |before: Option<usize>| {
        let asked = state.with(|s| s.items.iter().filter(|i| matches!(i.body, Body::User(..))).count());
        // Lo que manda el usuario se ve siempre, aunque haya estado leyendo más arriba.
        if before.is_some_and(|b| asked > b) {
            following.set_value(true);
        }
        request_animation_frame(follow);
        asked
    });
    // Lo que aparece debajo del chat (tareas, permisos, un pedido largo) lo achica.
    Effect::new(move |_| {
        if let Some(el) = log.get() {
            let resized = Closure::<dyn FnMut()>::new(follow);
            if let Ok(o) = web_sys::ResizeObserver::new(resized.as_ref().unchecked_ref()) {
                o.observe(&el);
            }
            // Vive tanto como el panel.
            resized.forget();
        }
    });
    // Al terminar, la lista de tareas deja el lugar a la respuesta.
    let tasks_open = Memo::new(move |_| state.with(|s| s.busy && s.tasks.iter().any(|t| t.status != TaskStatus::Completed)));

    let commands = Memo::new(move |_| {
        let mut all = vec![Command { name: NEW_CHAT.into(), description: say("Empezar una conversación nueva"), hint: String::new(), path: None, source: String::new(), inject: false, workflow: false }];
        all.push(Command { name: IMPORT.into(), description: say("Traer una sesión de Claude Code o de Codex, con toda la charla"), hint: String::new(), path: None, source: String::new(), inject: false, workflow: false });
        all.push(Command { name: RESUME.into(), description: say("Retomar una conversación anterior"), hint: String::new(), path: None, source: String::new(), inject: false, workflow: false });
        all.extend(model.with(|m| providers.with(|p| disk.with(|d| compose::catalog(m.as_ref(), p, d)))));
        if !all.iter().any(|c| c.name == RENAME) {
            all.push(Command { name: RENAME.into(), description: say("Ponerle nombre a la conversación"), hint: String::new(), path: None, source: String::new(), inject: false, workflow: false });
        }
        if !all.iter().any(|c| c.name == "compact") {
            all.push(Command { name: "compact".into(), description: say("Resumir lo hablado para liberar lugar"), hint: String::new(), path: None, source: String::new(), inject: false, workflow: false });
        }
        all
    });
    let trigger = Memo::new(move |_| draft.with(|d| compose::trigger(d)).filter(|t| !(folderless() && matches!(t, Trigger::File(..)))));
    let hints = Memo::new(move |_| match trigger.get() {
        _ if dismissed.get() => vec![],
        Some(Trigger::Command(q)) => commands
            .with(|c| compose::matching(c, &q))
            .into_iter()
            .map(|c| Hint { title: format!("/{} {}", c.name, c.hint), detail: c.description, tag: if c.inject { c.source } else { String::new() }, result: format!("/{} ", c.name) })
            .collect(),
        Some(Trigger::File(_, at)) => {
            let before = draft.with(|d| d.get(..at).unwrap_or_default().to_string());
            files.get().into_iter().map(|p| Hint { title: file_name(&p), detail: p.clone(), tag: String::new(), result: format!("{before}@{p} ") }).collect()
        }
        None => vec![],
    });
    Effect::new(move |_| {
        if let Some(Trigger::File(query, _)) = trigger.get() {
            request(&Request::FindFiles { cwd: String::new(), query });
        } else {
            files.set(vec![]);
        }
        selected.set(0);
    });
    let focus = move || {
        if let Some(el) = input.get_untracked() {
            let _ = el.focus();
        }
    };
    let accept = move |h: Hint| {
        draft.set(h.result);
        focus();
    };
    // Botones que escriben `/` o `@` por el usuario.
    let insert = move |sign: &str| {
        menu.set(None);
        dismissed.set(false);
        draft.update(|d| match sign {
            "/" => *d = "/".into(),
            _ => {
                if !d.is_empty() && !d.ends_with(char::is_whitespace) {
                    d.push(' ');
                }
                d.push_str(sign);
            }
        });
        focus();
    };

    let new_chat = move || {
        request(&Request::Close { chat: chat_id() });
        chat.set(new_id());
        save("chat", "");
        wanted_model.set(None);
        suggestion.set(None);
        unfolded.set(Default::default());
        opened.set(Default::default());
        state.set(ChatState::default());
    };
    let close_aside = move || {
        if let Some(id) = aside.get_untracked() {
            aside.set(None);
            drop_aside(id);
        }
    };
    let open_aside = move |text: String| {
        close_aside();
        picked.set(None);
        menu.set(None);
        quote.set(text);
        aside_draft.set(String::new());
        aside_state.set(ChatState::default());
        aside.set(Some(format!("{ASIDE}{}", new_id())));
        request_animation_frame(|| if let Ok(Some(el)) = document().query_selector(".aside input") { let _ = el.unchecked_into::<web_sys::HtmlElement>().focus(); });
    };
    // Lo pendiente es de una sola conversación.
    Effect::new(move |_| {
        chat.track();
        suggestion.set(None);
        computer.set(false);
        untrack(close_aside);
    });
    let ask_aside = move || {
        let (Some(id), Some(m), text) = (aside.get_untracked(), model.get_untracked(), aside_draft.get_untracked().trim().to_string()) else { return };
        if text.is_empty() || aside_state.with_untracked(|s| s.busy) {
            return;
        }
        let first = aside_state.with_untracked(|s| s.items.is_empty());
        aside_state.update(|s| s.user(text.clone(), now(), vec![]));
        aside_draft.set(String::new());
        if first {
            let about = quote.get_untracked();
            let about = if about.is_empty() { String::new() } else { format!("Sobre esta parte de tu respuesta:\n\n{about}\n\n") };
            request(&Request::Aside { cwd: String::new(), chat: chat_id(), id, provider: m.provider, model: m.id, effort: effort.get_untracked(), text: format!("{about}{text}\n\n(Es una pregunta aparte: contestá breve y no cambies nada.)") });
        } else {
            request(&Request::Send { chat: id, provider: m.provider, model: m.id, mode: Mode::Plan, effort: effort.get_untracked(), ultracode: false, cwd: String::new(), text, attachments: vec![], command: None, isolated: false, computer: false, site: None });
        }
    };
    // Con la lista a la vista, se mantiene al día.
    let ask_sessions = move || request(&Request::ListSessions { cwd: String::new(), chat: chat_id() });
    Effect::new(move |_| {
        if menu.get() != Some(Menu::Agents) || folderless() {
            return;
        }
        ask_sessions();
        if let Ok(clock) = set_interval_with_handle(ask_sessions, std::time::Duration::from_secs(4)) {
            on_cleanup(move || clock.clear());
        }
    });
    // Las cuentas pagas que se pueden usar, y si tienen la sesión iniciada.
    let paid = Memo::new(move |_| {
        let known = plans.with(|all| all.iter().map(|p| p.provider).collect::<Vec<_>>());
        providers.with(|all| compose::paid(all, &known))
    });
    Effect::new(move |_| if menu.get() == Some(Menu::Plans) { request(&Request::ListPlans) });
    let agents = Memo::new(move |_| state.with(ChatState::agents));
    let working = move || agents.with(|a| a.iter().filter(|a| !a.done).count());
    // Va a la línea del agente y la abre.
    let go_to = move |key: usize| {
        menu.set(None);
        opened.update(|o| {
            o.insert(key);
        });
        request_animation_frame(move || if let Ok(Some(el)) = document().query_selector(&format!(".log [data-item='{key}']")) {
            el.scroll_into_view();
        });
    };
    let show_chats = move || {
        menu.set(None);
        chat_filter.set(String::new());
        deleting.set(None);
        editing.set(None);
        saved_chats.set(Some(vec![]));
        request(&Request::ListChats { cwd: String::new() });
    };
    let open_chat = move |id: String| {
        saved_chats.set(None);
        if id != chat_id() {
            request(&Request::OpenChat { cwd: String::new(), chat: id });
        }
    };
    let edit_chat = move |chat: String, title: Option<String>, group: Option<String>, archived: Option<bool>| {
        editing.set(None);
        if let Some(t) = title.as_ref().filter(|t| chat == chat_id() && !t.trim().is_empty()) {
            set_title(t);
        }
        request(&Request::EditChat { cwd: String::new(), chat, title, group, archived });
    };
    // De quién falta iniciar sesión para seguir en esta conversación. Lo local no necesita cuenta.
    let needed = Memo::new(move |_| {
        let out = |p: ProviderId| providers.with(|all| all.iter().any(|s| s.provider == p && s.account.as_ref().is_some_and(|a| !a.signed)));
        if let Some((_, p)) = blocked.get().filter(|(c, _)| *c == chat.get()) {
            return Some(p).filter(|p| out(*p));
        }
        match (model.get(), wanted_model.get()) {
            (Some(m), _) => Some(m.provider).filter(|p| out(*p) && (*p != ProviderId::Ollama || m.id.ends_with("cloud"))),
            (None, Some((p, _))) => Some(p).filter(|p| out(*p) && *p != ProviderId::Ollama),
            _ => None,
        }
    });
    let expiring = Memo::new(move |_| {
        let who = model.get()?.provider;
        let at = providers.with(|all| all.iter().find(|s| s.provider == who)?.account.as_ref().filter(|a| a.signed)?.expires)?;
        (at < now() + 3 * 86_400 && snoozed.get() != Some(at)).then_some((who, at))
    });
    let sign_in = move |provider: ProviderId, console: bool| {
        code.set(String::new());
        signing.set(Some((provider, SignInStep::Waiting { url: None })));
        request(&Request::SignIn { provider, console });
        // Si el pedido se perdió se repite una vez, y si igual no aparece la página se avisa: no hay que quedarse esperando nada.
        let me = sign_try.with_value(|t| t.0) + 1;
        sign_try.set_value((me, false));
        let stuck = move || sign_try.with_value(|t| t.0) == me && signing.with_untracked(|s| matches!(s, Some((p, SignInStep::Waiting { url: None })) if *p == provider));
        set_timeout(move || if stuck() && !sign_try.with_value(|t| t.1) { request(&Request::SignIn { provider, console }) }, std::time::Duration::from_secs(5));
        set_timeout(move || if stuck() {
            request(&Request::CancelSignIn { provider });
            signing.set(Some((provider, SignInStep::Failed { message: "No se pudo abrir la página para iniciar sesión".into() })));
        }, std::time::Duration::from_secs(15));
    };
    // También si se inició sesión en otra ventana.
    Effect::new(move |_| {
        if let Some((id, _)) = blocked.get().filter(|_| needed.get().is_none()) {
            blocked.set(None);
            if id == chat_id() {
                request(&Request::Again { chat: id });
            }
        }
    });
    let find_outside = move || {
        outside.set(Some(None));
        brought.set(vec![]);
        request(&Request::ListOutside { cwd: String::new() });
    };
    let bring = move |s: Outside| {
        brought.update(|b| b.push(s.id.clone()));
        request(&Request::Import { cwd: String::new(), provider: s.provider, id: s.id, new: new_id() });
    };
    let fork_chat = move |chat: String| {
        saved_chats.set(None);
        request(&Request::ForkChat { cwd: String::new(), chat, new: new_id() });
    };
    let delete_chat = move |id: String| {
        // Borrar no se puede deshacer: el primer toque solo avisa.
        if deleting.get_untracked().as_ref() != Some(&id) {
            return deleting.set(Some(id));
        }
        deleting.set(None);
        if id == chat_id() {
            new_chat();
        }
        request(&Request::DeleteChat { cwd: String::new(), chat: id });
    };
    // Comando que necesita herramientas, y lo escrito cuando se intentó mandar con un modelo que no las usa.
    let unfit = RwSignal::new(None::<(String, String)>);
    // Lo que el usuario decidió mandar igual.
    let anyway = StoredValue::new(String::new());
    // Alcanza con un adjunto: puede traer escrito lo que se pide.
    let ready = move || draft.with(|d| !d.trim().is_empty()) || attached.with(|a| !a.is_empty());
    let send = move || {
        let text = draft.get_untracked().trim().to_string();
        if text == format!("/{NEW_CHAT}") {
            draft.set(String::new());
            return new_chat();
        }
        if text == format!("/{RESUME}") {
            draft.set(String::new());
            return show_chats();
        }
        // `/rename nombre`: solo cambia el título, no se manda nada al modelo.
        if let Some(rest) = text.strip_prefix(&format!("/{RENAME}")).filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) {
            draft.set(String::new());
            let name = rest.trim();
            if !name.is_empty() {
                edit_chat(chat_id(), Some(name.to_string()), None, None);
            }
            return;
        }
        if text == format!("/{IMPORT}") {
            draft.set(String::new());
            show_chats();
            return find_outside();
        }
        let Some(m) = model.get_untracked() else { return };
        if text.is_empty() && attached.with_untracked(Vec::is_empty) {
            return;
        }
        let command = commands.with_untracked(|c| compose::invoked(c, &text));
        if let Some(c) = command.as_ref().filter(|c| c.workflow && !m.tools && anyway.get_value() != text) {
            return unfit.set(Some((c.name.clone(), text)));
        }
        unfit.set(None);
        anyway.set_value(String::new());
        let compacting = text.split_whitespace().next() == Some("/compact");
        let mut attachments = if compacting { vec![] } else { attached.get_untracked() };
        if let Some(e) = editor.get_untracked().filter(|e| !compacting && use_editor.get_untracked() && !attachments.contains(&chosen(e))) {
            attachments.push(e);
        }
        // Hasta que escriba algo, la conversación se llama como lo que adjuntó.
        if state.with_untracked(|s| !s.items.iter().any(|i| matches!(&i.body, Body::User(t, _) if !t.is_empty()))) {
            set_title(&if text.is_empty() { attachments.iter().filter(|a| a.chosen()).map(Attachment::label).collect::<Vec<_>>().join(", ") } else { text.clone() });
        }
        save("chat", &chat_id());
        suggestion.set(None);
        let shown = attachments.iter().filter(|a| a.chosen()).cloned().collect();
        state.update(|s| s.user(text.clone(), now(), shown));
        draft.set(String::new());
        attached.set(vec![]);
        // La extensión completa `cwd` con la carpeta abierta.
        request(&Request::Send {
            chat: chat_id(), provider: m.provider, model: m.id, mode: mode.get_untracked(), effort: effort.get_untracked(),
            ultracode: ultracode.get_untracked(), cwd: String::new(), text, attachments, command, isolated: isolate.get_untracked(), computer: computer.get_untracked(),
            // La completa la extensión del navegador.
            site: None,
        });
    };
    let restore = move |before: String, after: String, paths: Vec<String>, undo: bool| {
        request(&Request::Restore { cwd: String::new(), chat: chat_id(), before, after, paths, undo });
    };
    // La extensión lo abre en el editor. `files`: ruta y copia con la que se compara.
    let compare = move |files: Vec<(String, String)>| {
        let files: Vec<_> = files.into_iter().map(|(path, before)| serde_json::json!({"path": path, "before": before})).collect();
        post(&serde_json::json!({"type": "compare", "chat": chat_id(), "files": files}).to_string());
    };
    let answer = move |id: String, answers: Option<Vec<Vec<String>>>| {
        state.update(|s| s.answered(&id));
        request(&Request::Answer { chat: chat_id(), question: id, answers });
    };
    let decide = move |id: String, decision| {
        request(&Request::Decide { chat: chat_id(), permission: id.clone(), decision });
        state.update(|s| s.answered(&id));
    };
    // Lo que se pide desde el editor: menú del código, atajos y botones del comparador.
    Effect::new(move |_| {
        let Some(action) = doing.get() else { return };
        saved_chats.set(None);
        match action {
            Action::Write { text } => {
                draft.update(|d| *d = if d.trim().is_empty() { text } else { format!("{d}\n{text}") });
                focus();
            }
            Action::Send { text } => {
                let old = draft.get_untracked();
                draft.set(text);
                send();
                // Sin modelo todavía no salió: queda escrito.
                if draft.with_untracked(String::is_empty) {
                    draft.set(old);
                }
            }
            Action::Decide { permission, decision } => {
                if state.with_untracked(|s| s.asks.iter().any(|a| a.id == permission)) {
                    decide(permission, decision);
                }
            }
            Action::New => {
                new_chat();
                focus();
            }
            Action::Focus => focus(),
            Action::Review => compare(state.with_untracked(ChatState::changed)),
        }
    });
    let choose = move |value: String| {
        let found = providers.with_untracked(|p| p.iter().flat_map(|p| &p.models).find(|m| model_key(m) == value).cloned());
        let Some(m) = found else { return };
        save("model", &value);
        wanted_model.set(None);
        pick_model(m);
    };
    let on_key = move |e: web_sys::KeyboardEvent| {
        if e.is_composing() {
            return;
        }
        if e.key() == "Escape" && menu.get_untracked().is_some() {
            return menu.set(None);
        }
        if e.alt_key() && matches!(e.key().as_str(), "ArrowUp" | "ArrowDown") {
            e.prevent_default();
            if let Some(el) = log.get_untracked() {
                jump(&el, e.key() == "ArrowDown");
            }
            return;
        }
        if let Some(text) = suggestion.get_untracked().filter(|_| e.key() == "Tab" && !e.shift_key() && draft.with_untracked(String::is_empty)) {
            e.prevent_default();
            suggestion.set(None);
            return draft.set(text);
        }
        let count = hints.with_untracked(Vec::len);
        match e.key().as_str() {
            "ArrowDown" if count > 0 => { e.prevent_default(); selected.update(|s| *s = (*s + 1) % count) }
            "ArrowUp" if count > 0 => { e.prevent_default(); selected.update(|s| *s = (*s + count - 1) % count) }
            "Escape" if count > 0 => { e.prevent_default(); dismissed.set(true) }
            "Escape" if state.with_untracked(|s| s.busy) => { e.prevent_default(); request(&Request::Stop { chat: chat_id() }) }
            "Enter" | "Tab" if count > 0 && !e.shift_key() => {
                e.prevent_default();
                let hint = hints.with_untracked(|h| h.get(selected.get_untracked()).cloned());
                // Un comando ya escrito entero se envía directo.
                match hint {
                    Some(h) if e.key() == "Enter" && h.result.trim() == draft.get_untracked().trim() => send(),
                    Some(h) => accept(h),
                    None => {}
                }
            }
            "Enter" if load("enter").as_deref() == Some("ctrlEnter") => if e.ctrl_key() || e.meta_key() { e.prevent_default(); send() },
            "Enter" if !e.shift_key() => { e.prevent_default(); send() }
            _ => {}
        }
        // Que la opción elegida quede a la vista al recorrer la lista.
        request_animation_frame(|| {
            if let Ok(Some(el)) = document().query_selector(".hints [aria-selected='true']") {
                el.scroll_into_view_with_bool(false);
            }
        });
    };

    // Una imagen adjunta, que se agranda al tocarla.
    let picture = move |a: &Attachment| {
        let Attachment::Image { name, media_type, data } = a else { return None };
        let (label, src) = (name.clone(), format!("data:{media_type};base64,{data}"));
        let shown = (label.clone(), src.clone());
        Some(view! {
            <button class="open" title=label.clone() on:click=move |_| {
                zoomed.set(Some(shown.clone()));
                if let Some(d) = zoom.get_untracked() { let _ = d.show_modal(); }
            }><img src=src alt=label.clone() /></button>
        })
    };
    // Cada elemento de la conversación.
    let show = move |item: Item| -> AnyView {
        match item.body {
                    Body::User(t, files) => view! { <div class="user" class:command=compose::command(&t).is_some()>{
                        (!files.is_empty()).then(|| view! { <div class="chips">{files.iter().map(|a| match picture(a) {
                            Some(p) => view! { <span class="thumb">{p}</span> }.into_any(),
                            None => view! { <span class="chip">{a.label()}</span> }.into_any(),
                        }).collect_view()}</div> })
                    }{
                        match compose::command(&t) {
                            Some((name, rest)) => view! {
                                <span class="invoked" title=say("Comando enviado")><span inner_html=icon::COMMAND></span>{name.to_string()}</span>
                                {(!rest.is_empty()).then(|| view! { <span class="request">{rest.to_string()}</span> })}
                            }.into_any(),
                            None => t.clone().into_any(),
                        }
                    }{item.at.filter(|_| on("timestamps")).map(|at| view! { <time>{clock(at)}</time> })}</div> }.into_any(),
                    Body::Peer { from, model, text } => view! { <div class="user peer"><small>{say(&format!("De la sesión «{from}» · {model}"))}</small>{text}</div> }.into_any(),
                    Body::Assistant(t) => view! { <div class="step md" inner_html=markdown::render(&t)></div> }.into_any(),
                    Body::Thinking(t) => view! { <details class="step think"><summary>{say("Razonamiento")}</summary><pre>{t}</pre></details> }.into_any(),
                    Body::Changes { before, after, files, undone, kept } => {
                        let all: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
                        let undo = undone.len() < files.len();
                        let pairs: Vec<_> = all.iter().map(|p| (p.clone(), before.clone())).collect();
                        let some: Vec<String> = all.iter().filter(|p| undone.contains(p) != undo).cloned().collect();
                        let (b, a) = (before.clone(), after.clone());
                        view! {
                            <div class="step changes">
                                <div class="line">
                                    <strong>{if files.len() == 1 { say("Cambió 1 archivo") } else { say(&format!("Cambió {} archivos", files.len())) }}</strong>
                                    <span class="grow"></span>
                                    <button class="link" on:click=move |_| compare(pairs.clone())>{say("Ver")}</button>
                                    <button class="link" on:click=move |_| restore(b.clone(), a.clone(), some.clone(), undo)>{if undo { say("Deshacer") } else { say("Rehacer") }}</button>
                                </div>
                                {files.into_iter().map(|f| {
                                    let off = undone.contains(&f.path);
                                    let (b, a, b2, p, p2) = (before.clone(), after.clone(), before.clone(), f.path.clone(), f.path.clone());
                                    let name = if off { say("Rehacer este archivo") } else { say("Deshacer este archivo") };
                                    view! {
                                        <div class="file" class:off=off>
                                            <button class="open" title=f.path.clone() on:click=move |_| compare(vec![(p.clone(), b.clone())])>
                                                <span class="folder">{f.path.strip_suffix(&file_name(&f.path)).unwrap_or_default().to_string()}</span><span class="text">{file_name(&f.path)}</span><span class="add">{format!("+{}", f.added)}</span><span class="del">{format!("−{}", f.removed)}</span>
                                            </button>
                                            <button class="icon" title=name.clone() aria-label=name.clone() on:click=move |_| restore(b2.clone(), a.clone(), vec![p2.clone()], !off) inner_html=if off { icon::REDO } else { icon::UNDO }></button>
                                        </div>
                                    }
                                }).collect_view()}
                                {kept.into_iter().map(|k| view! { <p class="note">{k}</p> }).collect_view()}
                            </div>
                        }.into_any()
                    }
                    Body::Ended(outcome, seconds) => {
                        let time = state::duration(seconds);
                        let (class, text) = match outcome {
                            Outcome::Completed => ("step end", say(&format!("Completado en {time}"))),
                            Outcome::Stopped => ("step end stopped", say(&format!("Detenido a los {time}"))),
                            Outcome::Failed => ("step end failed", say("No se completó")),
                        };
                        view! { <div class=class>{text}</div> }.into_any()
                    }
                    Body::Error(t) => view! { <div class="step error" role="alert">{t}</div> }.into_any(),
                    // El avance de un workflow queda a la vista, sin abrirlo.
                    Body::Tool { id, title, detail, done, ok, .. } if id.starts_with("workflow-") => { let name = title.clone(); view! {
                        <section class="step flow" class:bad=!ok class:running=!done aria-label=name>
                            <div class="box">
                            <div class="head">
                                <strong>{title}</strong>
                                {(!done).then(|| view! { <button on:click=move |_| decide(id.clone(), Decision::Deny)>{say("Detener")}</button> })}
                            </div>
                            <pre>{detail}</pre>
                            </div>
                        </section>
                    }.into_any() }
                    Body::Tool { kind, title, detail, about, output, done, ok, .. } => {
                        let status = if !done { say("en curso") } else if ok { say("listo") } else { say("no se hizo") };
                        let preview = if about.is_empty() { state::first_line(&detail) } else { "" };
                        // Sin parámetros no hay nada que mostrar.
                        let preview = if preview == "{}" { String::new() } else { preview.to_string() };
                        let hover = format!("{title} ({status})");
                        let lines = match output.lines().count() {
                            0 => String::new(),
                            1 => say("1 línea"),
                            n => say(&format!("{n} líneas")),
                        };
                        let (key, command) = (item.key, kind == Kind::Command);
                        let open = Memo::new(move |_| opened.with(|o| o.contains(&key)));
                        let name = if command { say("Comando") } else { compose::short_title(&title) };
                        let empty = output.is_empty() && matches!(detail.trim(), "" | "{}");
                        let content = StoredValue::new((detail, output));
                        view! {
                            <details class="step tool" data-item=key class:command=command class:empty=empty class:bad=!ok class:running=!done open=open
                                on:toggle=move |e| { let on = event_target::<web_sys::HtmlDetailsElement>(&e).open(); if on != open.get_untracked() { opened.update(|o| { if on { o.insert(key); } else { o.remove(&key); } }) } }>
                                <summary title=hover><strong>{name}</strong>{(!about.is_empty()).then(|| view! { <span class="about">{about}</span> })}<code>{preview}</code><span class="lines">{lines}</span><span class="sr">{status}</span></summary>
                                <Show when=move || open.get()>{move || {
                                    let (detail, output) = content.get_value();
                                    if command {
                                        view! { <div class="terminal"><pre class="typed">{detail}</pre><Output text=output/></div> }.into_any()
                                    } else {
                                        view! { <Detail text=detail/>{(!output.is_empty()).then(|| view! { <div class="terminal"><Output text=output/></div> })} }.into_any()
                                    }
                                }}</Show>
                            </details>
                        }.into_any()
                    }
                }
    };

    view! {
        <header>
            <span class="logo" inner_html=LOGO></span>
            <strong>{if folderless() { "Kravn" } else { "Kravn Code" }}</strong>
            <span class="grow"></span>
            <button class="icon" title=say("Ocultar los pasos") aria-label=say("Ocultar los pasos") aria-pressed=move || compact.get().to_string()
                on:click=move |_| { compact.update(|c| *c = !*c); save("compact", &flag(compact.get_untracked())) } inner_html=icon::EYE></button>
            <button class="icon" title=say("Volver a buscar modelos y comandos") aria-label=say("Actualizar") on:click=move |_| refresh() inner_html=icon::REFRESH></button>
            <button class="icon" title=say("Conversaciones anteriores") aria-label=say("Conversaciones anteriores") aria-expanded=move || saved_chats.with(Option::is_some).to_string()
                on:click=move |_| if saved_chats.with_untracked(Option::is_some) { saved_chats.set(None) } else { show_chats() } inner_html=icon::CLOCK></button>
            <button class="icon" title=say("Conversación nueva") aria-label=say("Conversación nueva") on:click=move |_| { saved_chats.set(None); new_chat() } inner_html=icon::PLUS></button>
        </header>
        <Show when=move || saved_chats.with(Option::is_some)>
            <section class="chats" aria-label=say("Conversaciones anteriores") on:keydown=move |e| if e.key() == "Escape" { saved_chats.set(None) }>
                <input type="search" placeholder=say("Buscar") aria-label=say("Buscar conversaciones") prop:value=move || chat_filter.get() on:input=move |e| {
                    let query = event_target_value(&e);
                    if query.trim().chars().count() > 2 {
                        request(&Request::SearchChats { cwd: String::new(), query: query.trim().into() });
                    }
                    chat_filter.set(query)
                }/>
                <Show when=move || outside.with(|o| o.is_none())>
                    <button class="link bring" on:click=move |_| find_outside()>{say("Traer sesiones de Claude Code o Codex")}</button>
                </Show>
                {move || outside.get().map(|found| {
                    let now = (js_sys::Date::now() / 1000.0) as u64;
                    let query = chat_filter.get().to_lowercase();
                    let searching = found.is_none();
                    let all: Vec<Outside> = found.unwrap_or_default().into_iter().filter(|s| s.title.to_lowercase().contains(&query)).collect();
                    let empty = !searching && all.is_empty();
                    let rows = all.into_iter().map(|s| {
                        let (id, id2, title, source) = (s.id.clone(), s.id.clone(), s.title.clone(), s.clone());
                        let about = format!("{}{} · {}", provider_name(s.provider), if s.open { format!(" · {}", say("abierta")) } else { String::new() }, compose::ago(now.saturating_sub(s.updated)));
                        view! {
                            <div class="row">
                                <button class="open" title=title.clone() disabled=move || brought.with(|b| b.contains(&id)) on:click=move |_| bring(source.clone())>
                                    <span class="label">{title.clone()}<small>{about}{move || brought.with(|b| b.contains(&id2)).then(|| format!(" · {}", say("traída")))}</small></span>
                                </button>
                            </div>
                        }
                    }).collect_view();
                    view! {
                        <div class="outside">
                            <header><h2>{say("Sesiones de Claude Code y Codex")}</h2><button class="link" on:click=move |_| outside.set(None)>{say("Volver")}</button></header>
                            <p class="note">{say("Cada una se abre en una pestaña nueva con toda la charla. La original no cambia.")}</p>
                            {searching.then(|| view! { <p class="note">{say("Buscando…")}</p> })}
                            {empty.then(|| view! { <p class="note">{say("No hay sesiones de este proyecto.")}</p> })}
                            {rows}
                        </div>
                    }
                })}
                <div class="chat-list" hidden=move || outside.with(|o| o.is_some())>
                    {move || {
                        let query = chat_filter.get().to_lowercase();
                        let found = hits.with(|(q, all)| if q.to_lowercase() == query.trim() { all.clone() } else { vec![] });
                        let now = (js_sys::Date::now() / 1000.0) as u64;
                        let all: Vec<ChatInfo> = saved_chats.get().unwrap_or_default().into_iter().filter(|c| c.title.to_lowercase().contains(&query) || c.group.to_lowercase().contains(&query) || found.iter().any(|h| h.chat == c.id)).collect();
                        let hidden = all.iter().filter(|c| c.archived).count();
                        let mut all: Vec<ChatInfo> = all.into_iter().filter(|c| c.archived == archived.get()).collect();
                        // Los grupos van primero, por nombre; dentro de cada uno, las más nuevas arriba.
                        all.sort_by_key(|c| (c.group.is_empty(), c.group.to_lowercase()));
                        let groups: std::collections::BTreeSet<String> = all.iter().filter(|c| !c.group.is_empty()).map(|c| c.group.clone()).collect();
                        let grouped = !groups.is_empty();
                        let switch = (hidden > 0 || archived.get()).then(|| view! {
                            <button class="link" on:click=move |_| archived.update(|a| *a = !*a)>{if archived.get() { say("Volver a las demás") } else { say(&format!("Ver archivadas ({hidden})")) }}</button>
                        });
                        if all.is_empty() {
                            return view! { <p class="note">{say("No hay conversaciones para mostrar.")}</p>{switch} }.into_any();
                        }
                        let mut last = None;
                        let rows = all.into_iter().map(|c| {
                            let title = (grouped && last.as_ref() != Some(&c.group)).then(|| if c.group.is_empty() { say("Sin grupo") } else { c.group.clone() });
                            last = Some(c.group.clone());
                            let (mine, info) = (c.id.clone(), c.clone());
                            let options = c.id.clone();
                            let hit = found.iter().find(|h| h.chat == c.id).map(|h| h.text.clone());
                            let (open, remove, me, asked) = (c.id.clone(), c.id.clone(), c.id.clone(), c.id.clone());
                            let model = c.model.rsplit('/').next().unwrap_or_default().to_string();
                            view! {
                                {title.map(|t| view! { <h2>{t}</h2> })}
                                <div class="row" class:on=move || chat.get() == me>
                                    <button class="open" title=c.title.clone() on:click=move |_| open_chat(open.clone())>
                                        <span class="label">{c.title.clone()}<small>{format!("{} · {model} · {}", provider_name(c.provider), compose::ago(now.saturating_sub(c.updated)))}</small>{hit.map(|h| view! { <small class="hit">{h}</small> })}</span>
                                    </button>
                                    <button class="icon" aria-label=say("Opciones de la conversación") title=say("Nombre, grupo y más")
                                        on:click=move |_| editing.update(|e| *e = if e.as_ref() == Some(&options) { None } else { Some(options.clone()) }) inner_html=icon::MORE></button>
                                    <button class="icon remove" aria-label=say("Borrar conversación") title=say("Borrar") on:click=move |_| delete_chat(remove.clone())>
                                        {move || if deleting.get().as_ref() == Some(&asked) { view! { <span>{say("¿Borrar?")}</span> }.into_any() } else { view! { <span inner_html=icon::TRASH></span> }.into_any() }}
                                    </button>
                                </div>
                                {move || (editing.get().as_ref() == Some(&mine)).then(|| {
                                    let (name, group) = (RwSignal::new(info.title.clone()), RwSignal::new(info.group.clone()));
                                    let (save_id, fork, file, was) = (info.id.clone(), info.id.clone(), info.id.clone(), info.archived);
                                    view! {
                                        <form class="edit" on:submit=move |e| { e.prevent_default(); edit_chat(save_id.clone(), Some(name.get_untracked()), Some(group.get_untracked().trim().into()), None) }>
                                            <label>{say("Nombre")}<input prop:value=name.get_untracked() on:input=move |e| name.set(event_target_value(&e))/></label>
                                            <label>{say("Grupo")}<input list="groups" placeholder=say("Ninguno") prop:value=group.get_untracked() on:input=move |e| group.set(event_target_value(&e))/></label>
                                            <div class="line">
                                                <button class="primary" type="submit">{say("Guardar")}</button>
                                                <button type="button" title=say("Sigue por otro camino sin tocar esta") on:click=move |_| fork_chat(fork.clone())>{say("Duplicar")}</button>
                                                <button type="button" on:click=move |_| edit_chat(file.clone(), None, None, Some(!was))>{if was { say("Desarchivar") } else { say("Archivar") }}</button>
                                            </div>
                                        </form>
                                    }
                                })}
                            }
                        }).collect_view();
                        view! { {rows}{switch}<datalist id="groups">{groups.into_iter().map(|g| view! { <option value=g></option> }).collect_view()}</datalist> }.into_any()
                    }}
                </div>
            </section>
        </Show>
        <div class="log" node_ref=log on:mouseup=move |e| {
            let (x, y) = (e.client_x(), e.client_y());
            // El editor actualiza la selección después de soltar.
            request_animation_frame(move || picked.set(picked_text().map(|t| (t, x, y))));
        } on:scroll=move |_| {
            scrolled();
            if picked.with_untracked(Option::is_some) { picked.set(None) }
        }>
            <Show when=move || state.with(|s| s.items.is_empty())>
                <div class="empty">
                    <span class="logo big" inner_html=LOGO></span>
                    <p>{say("Elegí un modelo y escribí qué necesitás.")}</p>
                    <p><code>"/"</code>{say(" comandos y skills · ")}<code>"@"</code>{say(" archivos")}</p>
                </div>
            </Show>
            <For each=move || state.with(|s| state::rows(&shown(&s.items), compact.get(), offset)) key=move |r| (state.with_untracked(|s| s.stamp), r.key, r.version, r.items.len(), r.steps) let:row>
                {row.new_day.then(|| view! { <div class="day">{day_name(row.items[0].at)}</div> })}
                {if row.steps && row.items.len() > 1 && row.items.iter().any(|i| matches!(i.body, Body::Tool { .. })) {
                    let (key, count) = (row.key, state::count(&row.items));
                    let last = row.items.iter().rev().find_map(|i| i.body.step());
                    let bad = row.items.iter().any(|i| matches!(i.body, Body::Tool { ok: false, .. }));
                    let running = row.items.iter().any(|i| matches!(i.body, Body::Tool { done: false, .. }));
                    let items = StoredValue::new(row.items);
                    view! {
                        <details class="step folded" class:bad=bad class:running=running open=move || unfolded.with(|u| u.contains(&key))
                            on:toggle=move |e| { let on = event_target::<web_sys::HtmlDetailsElement>(&e).open(); unfolded.update(|u| { if on { u.insert(key); } else { u.remove(&key); } }) }>
                            <summary><strong>{count}</strong><span class="last">{last}</span></summary>
                            <Show when=move || unfolded.with(|u| u.contains(&key))>{move || items.get_value().into_iter().map(show).collect_view()}</Show>
                        </details>
                    }.into_any()
                } else {
                    row.items.into_iter().map(show).collect_view().into_any()
                }}
            </For>
            <Show when=move || state.with(|s| s.busy && s.asks.is_empty() && s.questions.is_empty())>
                <Working state=state/>
            </Show>
        </div>
        {move || picked.get().map(|(text, x, y)| {
            let (a, b) = (text.clone(), text);
            view! {
                <div class="picked" style=format!("left:{}px;top:{}px", (x - 90).max(8), (y - 40).max(8))>
                    <button on:click=move |_| {
                        let cited = a.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n");
                        draft.update(|d| *d = if d.trim().is_empty() { format!("{cited}\n\n") } else { format!("{d}\n{cited}\n\n") });
                        picked.set(None);
                        focus();
                    }>{say("Citar")}</button>
                    <button on:click=move |_| open_aside(b.clone())>{say("Preguntar aparte")}</button>
                </div>
            }
        })}
        <Show when=move || state.with(|s| s.items.iter().filter(|i| matches!(i.body, Body::User(..))).count() > 1)>
            <div class="jump">
                <button class="icon" title=say("Tu mensaje anterior (Alt+↑)") aria-label=say("Tu mensaje anterior") on:click=move |_| if let Some(el) = log.get_untracked() { jump(&el, false) } inner_html=icon::UP></button>
                <button class="icon down" title=say("Tu mensaje siguiente (Alt+↓)") aria-label=say("Tu mensaje siguiente") on:click=move |_| if let Some(el) = log.get_untracked() { jump(&el, true) } inner_html=icon::UP></button>
            </div>
        </Show>
        <Show when=move || aside.with(Option::is_some)>
            <section class="ask aside" role="dialog" aria-label=say("Pregunta aparte") on:keydown=move |e| if e.key() == "Escape" { e.stop_propagation(); close_aside() }>
                <div class="line"><strong>{say("Pregunta aparte")}</strong><span class="grow"></span><button class="icon" title=say("Cerrar") aria-label=say("Cerrar") on:click=move |_| close_aside() inner_html=icon::CLOSE></button></div>
                <div class="aside-log">
                    {move || Some(quote.get()).filter(|q| !q.is_empty()).map(|q| view! { <blockquote>{q}</blockquote> })}
                    {move || aside_state.with(|s| s.items.clone()).into_iter().filter(|i| matches!(i.body, Body::User(..) | Body::Assistant(_) | Body::Error(_))).map(show).collect_view()}
                    <Show when=move || aside_state.with(|s| s.busy)><div class="step working" role="status">{say("Pensando…")}</div></Show>
                </div>
                <input placeholder=say("No queda en la conversación ni cambia archivos") aria-label=say("Tu pregunta") prop:value=move || aside_draft.get() on:input=move |e| aside_draft.set(event_target_value(&e))
                    on:keydown=move |e| if e.key() == "Enter" && !e.is_composing() { e.prevent_default(); ask_aside() }/>
            </section>
        </Show>
        {move || {
            let (who, step) = match (signing.get(), needed.get()) {
                (Some((who, step)), _) => (who, Some(step)),
                (None, Some(who)) => (who, None),
                _ => return None,
            };
            let name = account_name(who);
            let waiting = matches!(step, Some(SignInStep::Waiting { .. }));
            let failed = if let Some(SignInStep::Failed { message }) = &step { Some(say(message)) } else { None };
            let url = if let Some(SignInStep::Waiting { url }) = &step { url.clone() } else { None };
            let send_code = move || {
                let text = code.get_untracked().trim().to_string();
                if !text.is_empty() {
                    code.set(String::new());
                    request(&Request::SignInCode { provider: who, code: text });
                }
            };
            Some(view! {
                <section class="ask signin" role="alert" aria-label=say("Iniciar sesión")>
                    <strong>{say(&format!("Iniciá sesión en {} para seguir", name))}</strong>
                    {failed.map(|f| view! { <p class="note bad">{f}</p> })}
                    {if waiting { view! {
                        <p class="note">{if url.is_some() { say("Terminá en el navegador. Kravn sigue solo cuando esté listo.") } else { say("Abriendo el navegador…") }}</p>
                        {(who == ProviderId::Claude && url.is_some()).then(|| view! {
                            <div class="line">
                                <input placeholder=say("¿Te dio un código? Pegalo acá") aria-label=say("Código para iniciar sesión") autocomplete="off" prop:value=move || code.get() on:input=move |e| code.set(event_target_value(&e))
                                    on:keydown=move |e| if e.key() == "Enter" && !e.is_composing() { e.prevent_default(); send_code() }/>
                                <button on:click=move |_| send_code()>{say("Enviar código")}</button>
                            </div>
                        })}
                        <div class="line">
                            {url.map(|u| view! { <a class="link" href=u>{say("Abrir la página de nuevo")}</a> })}
                            <button on:click=move |_| { signing.set(None); request(&Request::CancelSignIn { provider: who }) }>{say("Cancelar")}</button>
                        </div>
                    }.into_any() } else { view! {
                        <p class="note">{say("Se abre la página oficial en el navegador. Kravn no ve tu contraseña.")}</p>
                        <button class="primary" on:click=move |_| sign_in(who, false)>{if step.is_some() { say("Probar de nuevo") } else { say("Iniciar sesión") }}</button>
                        {(who == ProviderId::Claude).then(|| view! { <button on:click=move |_| sign_in(who, true)>{say("Usar Anthropic Console, con pago por uso")}</button> })}
                        {step.is_some().then(|| view! { <button on:click=move |_| signing.set(None)>{say("Cerrar")}</button> })}
                    }.into_any() }}
                </section>
            })
        }}
        {move || {
            // Si cambió lo escrito o el modelo, ya no viene al caso.
            let (name, text) = unfit.get().filter(|(_, t)| draft.with(|d| d.trim() == t) && model.with(|m| m.as_ref().is_some_and(|m| !m.tools)))?;
            Some(view! {
                <section class="ask" role="alertdialog" aria-label=say("Este comando necesita un modelo con herramientas")>
                    <strong>{say(&format!("/{name} necesita un modelo con herramientas"))}</strong>
                    <p class="note">{say("Reparte el trabajo entre varios agentes, y el modelo que elegiste solo puede conversar. Elegí otro para usarlo.")}</p>
                    <div class="choices">
                        <button on:click=move |_| { anyway.set_value(text.clone()); send() }>{say("Usar igual")}</button>
                        <button on:click=move |_| unfit.set(None)>{say("Cancelar")}</button>
                    </div>
                </section>
            })
        }}
        {move || expiring.get().filter(|_| signing.with(|s| s.is_none())).map(|(who, at)| view! {
            <p class="expiring" role="status">
                <span>{say(&format!("Tu sesión de {} vence el {}", account_name(who), date(at, &[("day", "numeric"), ("month", "long")])))}</span>
                <button class="link" on:click=move |_| sign_in(who, false)>{say("Renovar")}</button>
                <button class="icon" title=say("Cerrar") aria-label=say("Cerrar") on:click=move |_| { snoozed.set(Some(at)); save("snoozed", &at.to_string()) } inner_html=icon::CLOSE></button>
            </p>
        })}
        <For each=move || state.with(|s| s.asks.clone()) key=|a| a.id.clone() let:ask>
            {
                let (yes, no) = (ask.id.clone(), ask.id.clone());
                let preview = (!ask.files.is_empty()).then(|| {
                    let message = serde_json::json!({"type": "preview", "permission": ask.id, "files": ask.files}).to_string();
                    view! { <button on:click=move |_| post(&message)>{say("Ver los cambios")}</button> }
                });
                view! {
                    <section class="ask" role="alertdialog" aria-label=say("Permiso")>
                        <strong>{ask.title}</strong>
                        <Detail text=if ask.id.starts_with("rule-") { ask.detail.lines().map(say).collect::<Vec<_>>().join("\n") } else { ask.detail }/>
                        <div class="choices">
                            <button class="primary" on:click=move |_| decide(yes.clone(), Decision::Allow)>{say("Permitir")}</button>
                            <button on:click=move |_| decide(no.clone(), Decision::Deny)>{say("Rechazar")}</button>
                            {preview}
                        </div>
                    </section>
                }
            }
        </For>
        <For each=move || state.with(|s| s.questions.clone()) key=|a| a.id.clone() let:asked>
            <Questions asked=asked on_answer=answer/>
        </For>
        <Show when=move || state.with(|s| !s.tasks.is_empty())>
            <details class="tasks" prop:open=tasks_open>
                <summary>{move || state.with(|s| say(&format!("Tareas: {} de {}", s.tasks.iter().filter(|t| t.status == TaskStatus::Completed).count(), s.tasks.len())))}</summary>
                <ul>
                    {move || state.with(|s| s.tasks.clone()).into_iter().map(|t| {
                        let (class, name) = match t.status { TaskStatus::Pending => ("", say("pendiente")), TaskStatus::InProgress => ("now", say("en curso")), TaskStatus::Completed => ("done", say("lista")) };
                        view! { <li class=class><span class="mark" inner_html=icon::CHECK></span><span>{t.text}</span><span class="sr">{name}</span></li> }
                    }).collect_view()}
                </ul>
            </details>
        </Show>
        <Show when=move || state.with(|s| s.isolated)>
            <div class="isolated">
                <span inner_html=icon::BRANCH></span><span class="text">{say("Copia separada del proyecto")}</span><span class="grow"></span>
                <button class="link" disabled=move || state.with(|s| s.busy) on:click=move |_| request(&Request::Merge { cwd: String::new(), chat: chat_id(), discard: false })>{say("Llevar al proyecto")}</button>
                <button class="link" disabled=move || state.with(|s| s.busy) on:click=move |_| {
                    // Descartar no se puede deshacer: el primer toque solo avisa.
                    if discarding.get_untracked() { request(&Request::Merge { cwd: String::new(), chat: chat_id(), discard: true }) }
                    discarding.update(|d| *d = !*d);
                }>{move || if discarding.get() { say("¿Descartar todo?") } else { say("Descartar") }}</button>
            </div>
        </Show>
        <footer>
            <Show when=move || hints.with(|h| !h.is_empty())>
                <ul class="hints" role="listbox" aria-label=say("Sugerencias")>
                    {move || hints.get().into_iter().enumerate().map(|(i, h)| {
                        let (title, detail, tag) = (h.title.clone(), h.detail.clone(), h.tag.clone());
                        view! {
                            <li
                                role="option"
                                aria-selected=move || (selected.get() == i).to_string()
                                on:mousedown=move |e| { e.prevent_default(); accept(h.clone()) }
                            >
                                <span class="line"><span class="name">{title}</span><span class="value">{tag}</span></span><span class="about">{detail}</span>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </Show>
            <Show when=move || menu.get().is_some()>
                <div class="backdrop" on:click=move |_| menu.set(None)></div>
            </Show>
            <Show when=move || menu.get() == Some(Menu::Add)>
                <div class="menu" role="menu">
                    <button role="menuitem" on:click=move |_| { menu.set(None); post(r#"{"type":"pick_files"}"#) }>
                        <span inner_html=icon::FILE></span><span class="label">{say("Adjuntar archivo o imagen")}</span>
                    </button>
                    {(!folderless()).then(|| view! {
                        <button role="menuitem" on:click=move |_| insert("@")>
                            <span class="sign">"@"</span><span class="label">{say("Mencionar un archivo del proyecto")}</span>
                        </button>
                    })}
                    <button role="menuitem" on:click=move |_| insert("/")>
                        <span class="sign">"/"</span><span class="label">{say("Comandos y skills")}</span>
                    </button>
                    <button role="menuitem" on:click=move |_| open_aside(String::new()) disabled=move || state.with(|s| s.items.is_empty())>
                        <span inner_html=icon::CHAT></span><span class="label">{say("Preguntar algo aparte")}<small>{say("Con todo lo hablado, sin que quede en la conversación")}</small></span>
                    </button>
                    <button class="switch" role="switch" aria-checked=move || computer.get().to_string() disabled=move || model.with(|m| m.as_ref().is_some_and(|m| !m.tools))
                        on:click=move |_| computer.update(|c| *c = !*c)>
                        <span inner_html=icon::SCREEN></span>
                        <span class="label">{say("Usar la computadora")}<small>{say("Abre tus programas, aprieta botones y escribe. Pide permiso para cada uno. La app Kravn tiene que estar abierta")}</small></span>
                        <span class="knob"></span>
                    </button>
                    {(!folderless()).then(|| view! {
                        <button role="menuitem" on:click=move |_| { menu.set(None); compare(state.with_untracked(ChatState::changed)) } disabled=move || state.with(|s| s.changed().is_empty())>
                            <span inner_html=icon::CODE></span><span class="label">{say("Revisar todos los cambios de esta conversación")}</span>
                        </button>
                        <button class="switch" role="switch" aria-checked=move || (isolate.get() || state.with(|s| s.isolated)).to_string() disabled=move || state.with(|s| s.isolated)
                            on:click=move |_| { isolate.update(|i| *i = !*i); save("isolate", &flag(isolate.get_untracked())) }>
                            <span inner_html=icon::BRANCH></span>
                            <span class="label">{say("Trabajar en una copia separada")}<small>{say("Tus archivos no cambian hasta que lleves los cambios al proyecto")}</small></span>
                            <span class="knob"></span>
                        </button>
                    })}
                </div>
            </Show>
            <Show when=move || menu.get() == Some(Menu::Mode)>
                <div class="menu" role="menu" aria-label=say("Permisos")>
                    <h2>{say("Permisos")}</h2>
                    {MODES.into_iter().map(|(m, key, name, about, svg)| (m, key, say(name), say(about), svg)).map(|(m, key, name, about, svg)| view! {
                        <button role="menuitemradio" aria-checked=move || (mode.get() == m).to_string()
                            on:click=move |_| { save("mode", key); mode.set(m); request(&Request::Mode { chat: chat_id(), mode: m }); menu.set(None) }>
                            <span inner_html=svg></span>
                            <span class="label">{name}<small>{about}</small></span>
                            <span class="check" inner_html=icon::CHECK></span>
                        </button>
                    }).collect_view()}
                </div>
            </Show>
            <Show when=move || menu.get() == Some(Menu::Agents)>
                <div class="menu agents" role="menu" aria-label=say("Agentes y otras sesiones")>
                    <div class="scroll">
                        <h2>{say("Agentes")}</h2>
                        <Show when=move || agents.with(Vec::is_empty)><p class="note">{say("Cuando el modelo abra agentes, se ven acá.")}</p></Show>
                        {move || agents.get().into_iter().map(|a| {
                            let status = if !a.done { say("en curso") } else if a.ok { say("listo") } else { say("no se hizo") };
                            let about = if a.done || a.step.is_empty() { status } else { format!("{status} · {}", a.step) };
                            view! {
                                <button role="menuitem" on:click=move |_| go_to(a.key)>
                                    <span class="dot" class:on=!a.done class:ok={a.done && a.ok} class:bad={a.done && !a.ok}></span>
                                    <span class="label">{a.title}<small>{about}</small></span>
                                </button>
                            }
                        }).collect_view()}
                        {(!folderless()).then(|| view! {
                            <h2>{say("Otras sesiones del proyecto")}</h2>
                            {move || sessions.get().map(|all| if all.is_empty() {
                                view! { <p class="note">{say("No hay otras abiertas")}</p> }.into_any()
                            } else {
                                all.into_iter().map(|s| {
                                    let (chat, status) = (s.chat.clone(), if s.busy { say("trabajando") } else { say("libre") });
                                    let place = if s.chat.is_none() { format!(" · {}", say("fuera de Kravn")) } else { String::new() };
                                    view! {
                                        <button role="menuitem" title=s.task disabled=s.chat.is_none() on:click=move |_| if let Some(c) = &chat { menu.set(None); post(&serde_json::json!({"type": "show_chat", "chat": c}).to_string()) }>
                                            <span class="dot" class:on=s.busy></span>
                                            <span class="label">{s.name}<small>{format!("{status} · {}{place}", s.model)}</small></span>
                                        </button>
                                    }
                                }).collect_view().into_any()
                            })}
                        })}
                    </div>
                </div>
            </Show>
            <Show when=move || menu.get() == Some(Menu::Plans)>
                <div class="menu" role="menu" aria-label=say("Consumo de tus planes")>
                    <div class="scroll">
                        {move || paid.get().into_iter().map(|(who, signed)| {
                            let plan = plans.with(|all| all.iter().find(|p| p.provider == who).cloned());
                            let title = match plan.as_ref().and_then(|p| p.name.as_ref()).filter(|_| signed) {
                                Some(name) => format!("{} · {name}", account_name(who)),
                                None => account_name(who).into(),
                            };
                            view! {
                                <h2 class="line"><span>{title}</span>{(!signed).then(|| view! {
                                    <button class="link" on:click=move |_| { menu.set(None); sign_in(who, false) }>{say("Iniciar sesión")}</button>
                                })}</h2>
                                {signed.then(|| match plan {
                                    Some(plan) => view! { <Spent plan/> }.into_any(),
                                    None => view! { <p class="note" role="status">{say("Consultando…")}</p> }.into_any(),
                                })}
                            }
                        }).collect_view()}
                    </div>
                </div>
            </Show>
            <Show when=move || menu.get() == Some(Menu::Usage)>
                <div class="menu usage" role="menu" aria-label=say("Uso")>
                    <h2>{say("Memoria de la conversación")}</h2>
                    {move || state.with(|s| s.usage.zip(s.used())).map(|((used, window), percent)| view! {
                        <Meter name=format!("{} {} {}", compose::tokens(used), say("de"), compose::tokens(window)) percent=percent as u32 note=String::new()/>
                    })}
                    <button role="menuitem" disabled=move || state.with(|s| s.busy) on:click=move |_| { menu.set(None); let kept = draft.get_untracked(); draft.set("/compact".into()); send(); draft.set(kept) }>
                        <span class="label">{say("Resumir lo hablado")}<small>{say("Libera lugar para seguir en la misma conversación")}</small></span>
                    </button>
                    {move || {
                        let own = model.get().map(|m| m.provider);
                        plans.get().into_iter().filter(|p| Some(p.provider) == own && !p.limits.is_empty()).map(|p| view! {
                            <h2>{say(&format!("Tu plan · {}", provider_name(p.provider)))}</h2>
                            <Spent plan=p/>
                        }).collect_view()
                    }}
                </div>
            </Show>
            <Show when=move || menu.get() == Some(Menu::Model)>
                <div class="menu" role="menu" aria-label=say("Modelo")>
                    <div class="scroll">
                        {move || providers.get().into_iter().map(|p| view! {
                            <h2 class="line"><span>{provider_name(p.provider)}</span>{p.account.clone().map(|a| {
                                view! { <button class="link" on:click=move |_| { menu.set(None); sign_in(p.provider, false) }>{if a.signed { say("Cambiar de cuenta") } else { say("Iniciar sesión") }}</button> }
                            })}</h2>
                            {p.reason.map(|r| view! { <p class="note">{say(&r)}</p> })}
                            {p.models.into_iter().map(|m| {
                                let (key, me) = (model_key(&m), model_key(&m));
                                view! {
                                    <button role="menuitemradio" data-key=key.clone() aria-checked=move || model.with(|c| c.as_ref().map(model_key).as_deref() == Some(me.as_str())).to_string()
                                        on:click=move |_| choose(key.clone())>
                                        <span class="label">{m.label}{(!m.tools).then(|| view! { <small>{say("Solo chat: no lee ni edita archivos")}</small> })}{m.small.then(|| view! { <small>{say("Modelo chico: para preguntas simples, no para skills")}</small> })}</span>
                                        <span class="check" inner_html=icon::CHECK></span>
                                    </button>
                                }
                            }).collect_view()}
                        }).collect_view()}
                        <Show when=move || providers.with(|p| p.len() < 4)><p class="note">{say("Buscando más modelos…")}</p></Show>
                    </div>
                    {move || model.get().filter(|m| !m.efforts.is_empty()).map(|m| {
                        let auto = m.default_effort.as_deref().map_or(say("automático"), |e| say(&format!("{}, de fábrica", effort_name(e).to_lowercase())));
                        let levels = m.efforts.clone();
                        view! {
                            <div class="effort">
                                <div class="line"><span>{say("Esfuerzo")}</span><span class="value">{move || effort.get().map_or(auto.clone(), |e| effort_name(&e).to_lowercase())}</span></div>
                                <div class="levels" role="group" aria-label=say("Esfuerzo")>
                                    {m.efforts.into_iter().enumerate().map(|(i, e)| {
                                        let (name, me, levels) = (effort_name(&e), e.clone(), levels.clone());
                                        view! {
                                            <button title=name.clone() aria-label=name data-effort=e.clone()
                                                aria-pressed=move || (effort.get().as_ref() == Some(&me)).to_string()
                                                class:on=move || effort.get().and_then(|c| levels.iter().position(|l| *l == c)).is_some_and(|c| i <= c)
                                                on:click=move |_| {
                                                    // Tocar el nivel elegido vuelve al automático.
                                                    let next = (effort.get_untracked().as_ref() != Some(&e)).then(|| e.clone());
                                                    save("effort", next.as_deref().unwrap_or_default());
                                                    effort.set(next);
                                                }></button>
                                        }
                                    }).collect_view()}
                                </div>
                                {m.ultracode.then(|| view! {
                                    <button class="switch" role="switch" aria-checked=move || ultracode.get().to_string() on:click=move |_| ultracode.update(|u| *u = !*u)>
                                        <span class="label">"Ultracode"<small>{say("Reparte tareas grandes entre varios agentes. Consume más de tu plan")}</small></span>
                                        <span class="knob"></span>
                                    </button>
                                })}
                            </div>
                        }
                    })}
                </div>
            </Show>
            <dialog class="zoom" node_ref=zoom aria-label=move || zoomed.get().map(|(name, _)| name)
                on:click=move |_| if let Some(d) = zoom.get_untracked() { d.close() } on:close=move |_| zoomed.set(None)>
                {move || zoomed.get().map(|(name, src)| view! {
                    <img src=src alt=name />
                    <button class="icon" title=say("Cerrar") aria-label=say("Cerrar") inner_html=icon::CLOSE></button>
                })}
            </dialog>
            <div class="composer">
                <Show when=move || attached.with(|a| !a.is_empty())>
                    <div class="chips">
                        {move || attached.get().into_iter().enumerate().map(|(i, a)| {
                            let label = a.label();
                            let remove = move |_| attached.update(|v| { v.remove(i); });
                            let Some(image) = picture(&a) else {
                                return view! { <button class="chip" title=say("Quitar") on:click=remove>{label}" ×"</button> }.into_any();
                            };
                            view! {
                                <span class="thumb">
                                    {image}
                                    <button class="remove" title=say("Quitar") aria-label=say("Quitar") on:click=remove>"×"</button>
                                </span>
                            }.into_any()
                        }).collect_view()}
                    </div>
                </Show>
                <textarea
                    node_ref=input
                    rows="2"
                    aria-label=say("Mensaje")
                    placeholder=move || suggestion.get().map_or(say("Pedile algo a Kravn"), |s| format!("{s}  (Tab)"))
                    prop:value=move || draft.get()
                    on:input=move |e| { dismissed.set(false); draft.set(event_target_value(&e)) }
                    on:keydown=on_key
                ></textarea>
                <div class="bar">
                    <button class="icon" title=say("Agregar contexto") aria-label=say("Agregar contexto") aria-expanded=move || (menu.get() == Some(Menu::Add)).to_string()
                        on:click=move |_| toggle(Menu::Add) inner_html=icon::PLUS></button>
                    <Show when=move || computer.get()>
                        <button class="icon on" title=say("Puede usar la computadora. Tocá para quitarlo") aria-label=say("Puede usar la computadora. Tocá para quitarlo") on:click=move |_| computer.set(false) inner_html=icon::SCREEN></button>
                    </Show>
                    <button class="pill model" title=move || model.get().map_or(say("Modelo y esfuerzo"), |m| say(&format!("Modelo y esfuerzo: {} · {}", provider_name(m.provider), m.label))) aria-expanded=move || (menu.get() == Some(Menu::Model)).to_string() on:click=move |_| toggle(Menu::Model)>
                        <span class="text">
                            {move || model.get().map_or(say("Buscando modelos…"), |m| m.label)}
                            {move || effort.get().filter(|_| model.with(|m| m.as_ref().is_some_and(|m| !m.efforts.is_empty()))).map(|e| format!(" · {}", effort_name(&e).to_lowercase()))}
                            {move || ultracode.get().then_some(" · ultracode")}
                        </span>
                        <span inner_html=icon::DOWN></span>
                    </button>
                    <button class="pill" class:working=move || { working() > 0 } title=move || match working() { 0 => say("Agentes y otras sesiones"), n => say(&format!("Agentes trabajando: {n}")) }
                        aria-label=move || match working() { 0 => say("Agentes y otras sesiones"), n => say(&format!("Agentes trabajando: {n}")) }
                        aria-expanded=move || (menu.get() == Some(Menu::Agents)).to_string() on:click=move |_| toggle(Menu::Agents)>
                        <span inner_html=icon::AGENTS></span>{move || Some(working()).filter(|n| *n > 0)}
                    </button>
                    <Show when=move || paid.with(|p| !p.is_empty())>
                        <button class="pill" title=say("Consumo de tus planes") aria-label=say("Consumo de tus planes") aria-expanded=move || (menu.get() == Some(Menu::Plans)).to_string()
                            on:click=move |_| toggle(Menu::Plans) inner_html=icon::MONEY></button>
                    </Show>
                    {move || editor.get().map(|a| view! {
                        <button class="pill context" class:off=move || !use_editor.get() aria-pressed=move || use_editor.get().to_string()
                            title=say("Incluir el archivo abierto y la selección") on:click=move |_| use_editor.update(|u| *u = !*u)>
                            <span inner_html=icon::FILE></span><span class="text">{a.label()}</span>
                        </button>
                    })}
                    <span class="grow"></span>
                    {move || state.with(ChatState::used).map(|u| view! {
                        <button class="pill" class:warn={u >= 80} title=say("Memoria de la conversación y uso del plan") aria-expanded=move || (menu.get() == Some(Menu::Usage)).to_string() on:click=move |_| toggle(Menu::Usage)>{format!("{u}%")}</button>
                    })}
                    <button class="pill mode" class:danger=move || mode.get() == Mode::Bypass title=say("Permisos") aria-expanded=move || (menu.get() == Some(Menu::Mode)).to_string() on:click=move |_| toggle(Menu::Mode)>
                        {move || MODES.into_iter().find(|m| m.0 == mode.get()).map(|(_, _, name, _, svg)| view! { <span inner_html=svg></span><span class="text">{say(name)}</span> })}
                    </button>
                    <Show when=move || state.with(|s| s.busy)>
                        <button class="send" title=say("Detener (Esc)") aria-label=say("Detener") on:click=move |_| request(&Request::Stop { chat: chat_id() }) inner_html=icon::STOP></button>
                    </Show>
                    // Mientras trabaja se le puede escribir igual: lo lee sin empezar de nuevo.
                    <Show when=move || !state.with(|s| s.busy) || ready()>
                        <button class="send" title=say("Enviar") aria-label=say("Enviar") disabled=move || !ready() || model.with(Option::is_none)
                            on:click=move |_| send() inner_html=icon::UP></button>
                    </Show>
                </div>
            </div>
        </footer>
    }
}

/// Lo que se ve mientras trabaja, con el tiempo que lleva.
#[component]
fn Working(state: RwSignal<ChatState>) -> impl IntoView {
    let now = || (js_sys::Date::now() / 1000.0) as u64;
    let time = RwSignal::new(now());
    // Desde cuándo no hay novedades.
    let news = RwSignal::new(now());
    Effect::new(move |_| {
        state.track();
        news.set(now());
    });
    let opened = now();
    if let Ok(clock) = set_interval_with_handle(move || time.set(now()), std::time::Duration::from_secs(1)) {
        on_cleanup(move || clock.clear());
    }
    let text = move || {
        let since = state.with_untracked(|s| state::began(&s.items)).unwrap_or(opened);
        state::working(time.get().saturating_sub(since), time.get().saturating_sub(news.get()))
    };
    // A un lector de pantalla no se le repite cada segundo.
    view! { <div class="step working"><span class="unseen" role="status">{say("Trabajando…")}</span><span aria-hidden="true">{text}</span></div> }
}

/// Lo consumido de un plan.
#[component]
fn Spent(plan: Plan) -> impl IntoView {
    let now = (js_sys::Date::now() / 1000.0) as u64;
    let note = match plan.reason {
        Some(r) => Some(say(&r)),
        None if plan.limits.is_empty() && plan.extra.is_none() => Some(say("Esta cuenta no tiene un plan con límites: paga por lo que usa")),
        None => None,
    };
    view! {
        {note.map(|n| view! { <p class="note">{n}</p> })}
        {plan.limits.into_iter().map(|l| view! { <Meter name=say(&l.name) percent=l.percent note=l.resets.map_or(String::new(), |r| say(&format!("se renueva {}", compose::until(r.saturating_sub(now)))))/> }).collect_view()}
        {plan.extra.map(|(name, value)| view! { <div class="meter"><div class="line"><span>{say(&name)}</span><span class="value">{value}</span></div></div> })}
    }
}

#[component]
fn Meter(name: String, percent: u32, note: String) -> impl IntoView {
    let percent = percent.min(100);
    view! {
        <div class="meter">
            <div class="line"><span>{name.clone()}</span><span class="value">{format!("{percent}%")}</span></div>
            <progress max="100" value=percent.to_string() aria-label=name></progress>
            {(!note.is_empty()).then(|| view! { <small>{note}</small> })}
        </div>
    }
}

/// Preguntas del modelo, con opciones y lugar para otra respuesta.
#[component]
fn Questions(asked: Asked, #[prop(into)] on_answer: Callback<(String, Option<Vec<Vec<String>>>)>) -> impl IntoView {
    let picked = RwSignal::new(vec![Vec::<String>::new(); asked.questions.len()]);
    let other = RwSignal::new(vec![String::new(); asked.questions.len()]);
    let id = StoredValue::new(asked.id.clone());
    let answers = move || -> Vec<Vec<String>> {
        let other = other.get();
        picked.get().into_iter().zip(other).map(|(mut p, o)| {
            if !o.trim().is_empty() {
                p.push(o.trim().into());
            }
            p
        }).collect()
    };
    let submit = move || {
        let all = untrack(answers);
        if all.iter().all(|a| !a.is_empty()) {
            on_answer.run((id.get_value(), Some(all)));
        }
    };
    // Una sola pregunta con una sola respuesta se contesta tocando la opción.
    let direct = asked.questions.len() == 1 && !asked.questions[0].multiple;
    view! {
        <section class="ask questions" role="dialog" aria-label=say("Pregunta del modelo")>
            {asked.questions.into_iter().enumerate().map(|(i, q)| {
                let multiple = q.multiple;
                view! {
                    <fieldset>
                        <legend>{q.text}</legend>
                        {multiple.then(|| view! { <small>{say("Podés elegir varias")}</small> })}
                        <div class="choices">
                            {q.options.into_iter().map(|o| {
                                let (label, me) = (o.label.clone(), o.label.clone());
                                view! {
                                    <button aria-pressed=move || picked.with(|p| p[i].contains(&me)).to_string() on:click=move |_| {
                                        picked.update(|p| match p[i].iter().position(|x| *x == label) {
                                            Some(at) => drop(p[i].remove(at)),
                                            None if multiple => p[i].push(label.clone()),
                                            None => p[i] = vec![label.clone()],
                                        });
                                        if direct {
                                            submit();
                                        } else if !multiple {
                                            other.update(|o| o[i].clear());
                                        }
                                    }>
                                        <span class="label">{o.label}{(!o.description.is_empty()).then(|| view! { <small>{o.description}</small> })}</span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                        <input placeholder=say("Otra respuesta") aria-label=say("Otra respuesta") prop:value=move || other.with(|o| o[i].clone())
                            on:input=move |e| {
                                let text = event_target_value(&e);
                                if !multiple && !text.trim().is_empty() {
                                    picked.update(|p| p[i].clear());
                                }
                                other.update(|o| o[i] = text);
                            }
                            on:keydown=move |e| if e.key() == "Enter" && !e.is_composing() { submit() }/>
                    </fieldset>
                }
            }).collect_view()}
            <div class="line">
                <button class="primary" disabled=move || answers().iter().any(Vec::is_empty) on:click=move |_| submit()>{say("Responder")}</button>
                <button on:click=move |_| on_answer.run((id.get_value(), None))>{say("Omitir")}</button>
            </div>
        </section>
    }
}

/// Lo que devolvió un comando. Si es largo se ve cómo empieza y cómo termina.
#[component]
fn Output(text: String) -> impl IntoView {
    const START: usize = 3;
    const END: usize = 8;
    let all: Vec<String> = text.lines().map(Into::into).collect();
    let hidden = all.len().saturating_sub(START + END);
    let whole = RwSignal::new(hidden < 3);
    let all = StoredValue::new(all);
    let part = move |from: usize, to: usize| all.with_value(|a| a[from..to].join("\n"));
    let len = all.with_value(Vec::len);
    (len > 0).then(|| view! {
        <div class="output">
            <Show when=move || whole.get() fallback=move || view! {
                <pre>{part(0, START)}</pre>
                <button class="link more" on:click=move |_| whole.set(true)>{say(&format!("{hidden} líneas más"))}</button>
                <pre>{part(len - END, len)}</pre>
            }><pre>{part(0, len)}</pre></Show>
        </div>
    })
}

/// Texto de un comando o un diff, con las líneas agregadas y quitadas marcadas.
#[component]
fn Detail(text: String) -> impl IntoView {
    (!text.trim().is_empty()).then(|| {
        let lines = text
            .lines()
            .map(|l| {
                let class = if l.starts_with('+') { "add" } else if l.starts_with('-') { "del" } else { "" };
                view! { <span class=class>{format!("{l}\n")}</span> }
            })
            .collect_view();
        view! { <pre class="detail">{lines}</pre> }
    })
}
