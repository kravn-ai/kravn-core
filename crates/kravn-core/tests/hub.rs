mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kravn_core::{detect::Env, hub::Hub};
use kravn_protocol::{Decision, Entry, Event, Mode, Outcome, ProviderId, Request};
use serde_json::Value;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

fn setup() -> (tempfile::TempDir, Hub, UnboundedReceiver<Event>) {
    let dir = tempfile::tempdir().unwrap();
    support::fake(dir.path(), "claude", "claude", &dir.path().join("log"));
    let env = Env { home: dir.path().into(), path: vec![dir.path().into()], ollama_url: "http://127.0.0.1:1".into() };
    let (tx, rx) = unbounded_channel();
    let hub = Hub::new(env, "/no/existe".into(), dir.path().into(), tx);
    (dir, hub, rx)
}

fn send(dir: &Path, text: &str) -> Request {
    Request::Send { chat: "c".into(), provider: ProviderId::Claude, model: "opus".into(), mode: Mode::Ask, cwd: dir.display().to_string(), text: text.into(), effort: None, ultracode: false, attachments: vec![], command: None, isolated: false, computer: false, site: None }
}

async fn next(rx: &mut UnboundedReceiver<Event>) -> Event {
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("sin evento").unwrap();
        // Llega después de la respuesta, en cualquier momento.
        if !matches!(e, Event::Suggestion { .. }) {
            return e;
        }
    }
}

fn answers(dir: &Path) -> Vec<Value> {
    let log = std::fs::read_to_string(dir.join("log")).unwrap();
    log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|v| v["type"] == "control_response").map(|v| v["response"]["response"]["behavior"].clone()).collect()
}

#[tokio::test]
async fn close_denies_pending_permission() {
    let (dir, mut hub, mut rx) = setup();
    hub.handle(send(dir.path(), "permiso"));
    assert!(matches!(next(&mut rx).await, Event::Permission { .. }));
    hub.handle(Request::Close { chat: "c".into() });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(answers(dir.path()), ["deny"]);
}

#[tokio::test]
async fn a_stopped_request_does_not_say_it_was_completed() {
    let (dir, mut hub, mut rx) = setup();
    hub.handle(send(dir.path(), "permiso"));
    assert!(matches!(next(&mut rx).await, Event::Permission { .. }));
    hub.handle(Request::Stop { chat: "c".into() });
    loop {
        match next(&mut rx).await {
            Event::Ended { outcome, .. } => break assert_eq!(outcome, Outcome::Stopped),
            Event::Done { .. } => panic!("terminó sin avisar cómo"),
            _ => {}
        }
    }
    assert!(matches!(next(&mut rx).await, Event::Done { .. }));
}

#[tokio::test]
async fn changing_the_mode_closes_the_question_and_goes_on() {
    // Desde el menú, o con un mensaje escrito mientras responde.
    let mut later = send(Path::new("/"), "seguí");
    if let Request::Send { mode, .. } = &mut later { *mode = Mode::Bypass; }
    for change in [Request::Mode { chat: "c".into(), mode: Mode::Bypass }, later] {
        let (dir, mut hub, mut rx) = setup();
        hub.handle(send(dir.path(), "permiso"));
        let Event::Permission { id: asked, .. } = next(&mut rx).await else { panic!() };
        hub.handle(change);
        let Event::Settled { id, .. } = next(&mut rx).await else { panic!() };
        assert_eq!(id, asked);
        while !matches!(next(&mut rx).await, Event::Done { .. }) {}
        assert_eq!(answers(dir.path()), ["allow"]);
    }
}

#[tokio::test]
async fn unknown_permission_is_ignored() {
    let (dir, mut hub, mut rx) = setup();
    hub.handle(send(dir.path(), "permiso"));
    next(&mut rx).await;
    hub.handle(Request::Decide { chat: "c".into(), permission: "otro".into(), decision: Decision::Allow });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(answers(dir.path()).is_empty());
}

#[tokio::test]
async fn bad_line_does_not_stop_core() {
    let (dir, mut hub, mut rx) = setup();
    hub.handle_line("{no es json");
    assert!(matches!(next(&mut rx).await, Event::Error { chat: None, .. }));
    hub.handle_line(&serde_json::to_string(&send(dir.path(), "hola")).unwrap());
    assert!(matches!(next(&mut rx).await, Event::Text { .. }));
}

#[tokio::test]
async fn claude_uses_the_project_memory_and_the_request_is_logged() {
    let (dir, mut hub, mut rx) = setup();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(&repo).unwrap();
    hub.handle(send(&repo, "hola"));
    while !matches!(next(&mut rx).await, Event::Done { .. }) {}
    let start = std::fs::read_to_string(dir.path().join("log")).unwrap().lines().next().unwrap().to_string();
    assert!(start.contains("autoMemoryDirectory") && start.replace(r"\\\\", "/").contains("proyecto/.kravn/memory"), "{start}");
    let day = std::fs::read_dir(repo.join(".kravn/memory/journal")).unwrap().next().unwrap().unwrap().path();
    let text = std::fs::read_to_string(day).unwrap();
    assert!(text.contains("Claude opus") && text.contains("Request: hola") && text.contains("Result: hola"), "{text}");
}

#[tokio::test]
async fn project_rules_and_mcp_reach_claude_without_exposing_keys() {
    let (dir, mut hub, mut rx) = setup();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(repo.join(".kravn/rules")).unwrap();
    std::fs::write(repo.join(".kravn/rules/a.md"), "regla propia").unwrap();
    std::fs::write(repo.join(".kravn/mcp.json"), r#"{"mcpServers":{"m":{"command":"m","env":{"K":"clave-privada"}}}}"#).unwrap();
    hub.handle(send(&repo, "hola"));
    assert!(matches!(next(&mut rx).await, Event::Tool { title, detail, .. } if title == "Contexto: 1 regla, 1 MCP" && detail.contains("m (Kravn)") && !detail.contains("clave")));
    while !matches!(next(&mut rx).await, Event::Done { .. }) {}
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    let mut log = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
    let start = log.next().unwrap();
    let args: Vec<&str> = start["start"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert!(args.iter().any(|a| a.contains("regla propia")) && !args.iter().any(|a| a.contains("clave-privada")), "{args:?}");
    let file = Path::new(args[args.iter().position(|a| *a == "--mcp-config").unwrap() + 1]);
    assert!(log.next().unwrap()["mcp"].as_str().unwrap().contains("clave-privada"));
    assert!(!file.exists(), "el archivo con claves tiene que desaparecer enseguida");
}

#[tokio::test]
async fn a_closed_conversation_can_be_reopened_and_continued() {
    let (dir, mut hub, mut rx) = setup();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(&repo).unwrap();
    let cwd = repo.display().to_string();
    let done = async |rx: &mut UnboundedReceiver<Event>| while !matches!(next(rx).await, Event::Done { .. }) {};
    hub.handle(send(&repo, "primero"));
    done(&mut rx).await;
    let log = || std::fs::read_to_string(dir.path().join("log")).unwrap();
    // Con la sesión de Claude Code en su lugar, se retoma.
    std::fs::create_dir_all(dir.path().join(".claude/projects/x")).unwrap();
    std::fs::write(dir.path().join(".claude/projects/x/s1.jsonl"), "").unwrap();
    for again in [true, false] {
        // Como si se cerrara y abriera el editor.
        drop(hub);
        std::fs::remove_file(dir.path().join("log")).unwrap();
        let (tx, new) = unbounded_channel();
        rx = new;
        hub = Hub::new(Env { home: dir.path().into(), path: vec![dir.path().into()], ollama_url: "http://127.0.0.1:1".into() }, "/no/existe".into(), dir.path().into(), tx);
        hub.handle(Request::ListChats { cwd: cwd.clone() });
        assert!(matches!(next(&mut rx).await, Event::Chats { chats } if chats.len() == 1 && chats[0].title == "primero" && chats[0].model == "opus"));
        hub.handle(Request::OpenChat { cwd: cwd.clone(), chat: "c".into() });
        let Event::History { entries, .. } = next(&mut rx).await else { panic!("sin historial") };
        assert!(entries.len() >= 2, "{entries:?}");
        assert!(matches!(entries.last(), Some(Entry::Event { event: Event::Ended { outcome: Outcome::Completed, .. } })), "{entries:?}");
        hub.handle(send(&repo, "segundo"));
        done(&mut rx).await;
        assert_eq!(log().contains("--resume"), again);
        // Sin esa sesión, recibe lo que guardó Kravn.
        assert_eq!(log().contains("Usuario: primero"), !again);
        let _ = std::fs::remove_file(dir.path().join(".claude/projects/x/s1.jsonl"));
    }
    hub.handle(Request::DeleteChat { cwd, chat: "c".into() });
    assert!(matches!(next(&mut rx).await, Event::Chats { chats } if chats.is_empty()));
}

#[tokio::test]
async fn sessions_of_a_project_see_and_write_to_each_other() {
    use kravn_core::peers::{self, Message};
    let (dir, mut hub, mut rx) = setup();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(&repo).unwrap();
    let done = async |rx: &mut UnboundedReceiver<Event>| while !matches!(next(rx).await, Event::Done { .. }) {};
    let log = || std::fs::read_to_string(dir.path().join("log")).unwrap();
    let message = |text: &str, quiet| Message { from: "Otra".into(), short: "abc123".into(), model: "Codex m".into(), text: text.into(), quiet, mode: None };
    hub.handle(send(&repo, "Cambiar las rutas"));
    done(&mut rx).await;
    let me = peers::others(dir.path(), &repo, "z").pop().unwrap();
    assert_eq!((me.name.as_str(), me.busy, me.session.as_deref()), ("Cambiar las rutas", false, Some("s1")));

    // Libre: se pone a trabajar.
    assert!(peers::deliver(&me, &message("¿tocás el menú?", false)).await.unwrap().contains("Estaba libre"));
    assert!(matches!(next(&mut rx).await, Event::Message { from, .. } if from == "Otra"));
    assert!(matches!(next(&mut rx).await, Event::Started { .. }));
    done(&mut rx).await;
    assert!(log().contains("tocás el menú") || log().contains("toc\\u00e1s el men"), "{}", log());

    // Un aviso no la despierta: espera al próximo pedido.
    peers::deliver(&me, &message("aviso", true)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rx.try_recv().map_or(true, |e| matches!(e, Event::Suggestion { .. })) && !log().contains("aviso_de_kravn"));

    // Trabajando: lo lee sin esperar al final.
    hub.handle(send(&repo, "permiso"));
    while !matches!(next(&mut rx).await, Event::Done { .. } | Event::Permission { .. }) {}
    assert!(log().contains("aviso_de_kravn") && log().contains("Pedido del usuario:"));
    hub.handle(send(&repo, "permiso"));
    while !matches!(next(&mut rx).await, Event::Permission { .. }) {}
    let me = peers::others(dir.path(), &repo, "z").pop().unwrap();
    assert!(me.busy);
    assert!(peers::deliver(&me, &message("urgente", false)).await.unwrap().contains("Está trabajando"));
    done(&mut rx).await;
    assert!(log().contains("urgente"));

    // Dos modelos no se quedan charlando para siempre.
    let mut paused = false;
    for _ in 0..=peers::MAX_WAKES {
        let me = peers::others(dir.path(), &repo, "z").pop().unwrap();
        if peers::deliver(&me, &message("otra", false)).await.unwrap().contains("No insistas") {
            paused = true;
            break;
        }
        done(&mut rx).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(paused);

    hub.handle(Request::Close { chat: "c".into() });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(peers::others(dir.path(), &repo, "z").is_empty());
}

#[tokio::test]
async fn a_conversation_goes_on_with_a_model_of_another_provider() {
    let (dir, mut hub, mut rx) = setup();
    support::fake(dir.path(), "codex", "codex", &dir.path().join("log"));
    // La sesión de Claude Code existe: aun así no sirve para seguir lo que se habló con otro.
    std::fs::create_dir_all(dir.path().join(".claude/projects/x")).unwrap();
    std::fs::write(dir.path().join(".claude/projects/x/s1.jsonl"), "").unwrap();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(&repo).unwrap();
    let with = |provider, name: &str, text: &str| {
        let mut r = send(&repo, text);
        if let Request::Send { provider: p, model, .. } = &mut r {
            (*p, *model) = (provider, name.into());
        }
        r
    };
    let done = async |rx: &mut UnboundedReceiver<Event>| while !matches!(next(rx).await, Event::Done { .. }) {};
    let take = || {
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        std::fs::write(dir.path().join("log"), "").unwrap();
        log
    };
    hub.handle(with(ProviderId::Claude, "opus", "primero"));
    done(&mut rx).await;
    take();

    hub.handle(with(ProviderId::Codex, "gpt", "segundo"));
    done(&mut rx).await;
    let log = take();
    assert!(log.contains("thread/start") && !log.contains("thread/resume"), "{log}");
    assert!(log.contains("Usuario: primero") && log.contains("Asistente: hola"), "{log}");
    // Ya lo sabe: no se le repite.
    hub.handle(with(ProviderId::Codex, "gpt", "tercero"));
    done(&mut rx).await;
    assert!(!take().contains("Usuario: primero"));

    hub.handle(with(ProviderId::Claude, "opus", "cuarto"));
    done(&mut rx).await;
    let log = take();
    assert!(!log.contains("--resume") && log.contains("Usuario: primero") && log.contains("Usuario: tercero"), "{log}");

    // También si se cambia justo después de volver a abrir el editor.
    hub.handle(Request::Close { chat: "c".into() });
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(hub);
    let (tx, mut rx) = unbounded_channel();
    let mut hub = Hub::new(Env { home: dir.path().into(), path: vec![dir.path().into()], ollama_url: "http://127.0.0.1:1".into() }, "/no/existe".into(), dir.path().into(), tx);
    hub.handle(with(ProviderId::Codex, "gpt", "quinto"));
    done(&mut rx).await;
    let log = take();
    assert!(!log.contains("thread/resume") && log.contains("Usuario: cuarto"), "{log}");
    hub.handle(Request::ListChats { cwd: repo.display().to_string() });
    assert!(matches!(next(&mut rx).await, Event::Chats { chats } if chats.len() == 1 && chats[0].provider == ProviderId::Codex));
}

#[tokio::test]
async fn a_reopened_conversation_can_be_woken_by_another_session() {
    use kravn_core::peers::{self, Message};
    let (dir, mut hub, mut rx) = setup();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(dir.path().join(".claude/projects/x")).unwrap();
    std::fs::write(dir.path().join(".claude/projects/x/s1.jsonl"), "").unwrap();
    let done = async |rx: &mut UnboundedReceiver<Event>| while !matches!(next(rx).await, Event::Done { .. }) {};
    hub.handle(send(&repo, "Cambiar las rutas"));
    done(&mut rx).await;
    drop(hub);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(peers::others(dir.path(), &repo, "z").is_empty());
    std::fs::remove_file(dir.path().join("log")).unwrap();

    // Se vuelve a abrir el editor: solo mostrarla alcanza para que las demás la vean, sin abrir el programa.
    let (tx, mut rx) = unbounded_channel();
    let mut hub = Hub::new(Env { home: dir.path().into(), path: vec![dir.path().into()], ollama_url: "http://127.0.0.1:1".into() }, "/no/existe".into(), dir.path().into(), tx);
    let ready = Request::Ready { chat: "c".into(), provider: ProviderId::Claude, model: "opus".into(), mode: Mode::Bypass, effort: None, cwd: repo.display().to_string(), title: String::new() };
    hub.handle(ready.clone());
    hub.handle(ready);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let me = peers::others(dir.path(), &repo, "z").pop().expect("no figura");
    assert_eq!((me.name.as_str(), me.task.as_str(), me.busy), ("Cambiar las rutas", "Cambiar las rutas", false));
    assert!(!dir.path().join("log").exists(), "abrió el programa sin que nadie lo pida");
    // Se la puede volver a mostrar entera.
    hub.handle(Request::OpenChat { cwd: repo.display().to_string(), chat: "c".into() });
    assert!(matches!(next(&mut rx).await, Event::History { entries, running: false, .. } if entries.len() >= 2));

    // Quien pide tiene menos permisos: valen esos.
    let message = Message { from: "Otra".into(), short: "abc123".into(), model: "Codex m".into(), text: "hacé tu parte".into(), quiet: false, mode: Some(Mode::Ask) };
    assert!(peers::deliver(&me, &message).await.unwrap().contains("Estaba libre"));
    assert!(matches!(next(&mut rx).await, Event::Message { .. }));
    assert!(matches!(next(&mut rx).await, Event::Started { .. }));
    done(&mut rx).await;
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    assert!(log.contains("--resume") && log.contains("tu parte") && log.contains("\"default\"") && !log.contains("bypassPermissions"), "{log}");
}

#[tokio::test]
async fn a_request_says_which_other_sessions_are_open() {
    let (dir, mut hub, mut rx) = setup();
    let repo = dir.path().join("proyecto");
    std::fs::create_dir_all(&repo).unwrap();
    let done = async |rx: &mut UnboundedReceiver<Event>| while !matches!(next(rx).await, Event::Done { .. }) {};
    let count = || std::fs::read_to_string(dir.path().join("log")).unwrap().matches("Otras sesiones abiertas").count();
    hub.handle(send(&repo, "Rutas"));
    done(&mut rx).await;
    assert_eq!(count(), 0);
    let mut other = send(&repo, "Menú");
    if let Request::Send { chat, .. } = &mut other { *chat = "d".into(); }
    hub.handle(other.clone());
    done(&mut rx).await;
    assert_eq!(count(), 1);
    // Ya lo sabe.
    hub.handle(other);
    done(&mut rx).await;
    assert_eq!(count(), 1);

    // La lista del panel: las demás, sin la que pregunta.
    hub.handle(Request::ListSessions { cwd: repo.display().to_string(), chat: "d".into() });
    let sessions = loop {
        if let Event::Sessions { sessions } = next(&mut rx).await { break sessions; }
    };
    let ours: Vec<_> = sessions.iter().filter_map(|s| Some((s.chat.as_deref()?, s.name.as_str(), s.busy))).collect();
    assert_eq!(ours, [("c", "Rutas", false)]);
}

#[tokio::test]
async fn every_paid_plan_is_shown_without_opening_a_conversation() {
    let (dir, mut hub, mut rx) = setup();
    support::fake(dir.path(), "codex", "codex", &dir.path().join("log"));
    support::fake(dir.path(), "agy", "agy", &dir.path().join("log"));
    hub.handle(Request::ListPlans);
    let mut plans = vec![];
    while plans.len() < 3 {
        if let Event::Plan { plan } = next(&mut rx).await { plans.push((plan.name.unwrap_or_default(), plan.limits[0].name.clone(), plan.limits[0].percent)); }
    }
    plans.sort();
    assert_eq!(plans, [(String::new(), "Semana".into(), 25), ("Max".into(), "Semana".into(), 14), ("Plus".into(), "5 horas".into(), 7)]);
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    assert!(!log.contains(r#""type": "user""#) && !log.contains("turn/start") && !log.contains("thread/start"), "{log}");
}

/// Un Ollama de mentira con los modelos que diga `models`.
async fn ollama(models: Arc<Mutex<Vec<&'static str>>>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let body = if buf[..n].starts_with(b"GET /api/tags") {
                let all: Vec<_> = models.lock().unwrap().iter().map(|m| serde_json::json!({"name": m, "digest": m})).collect();
                serde_json::json!({"models": all})
            } else {
                serde_json::json!({"capabilities": ["completion", "tools"], "model_info": {}, "details": {}})
            };
            let body = body.to_string();
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
        }
    });
    url
}

#[tokio::test]
async fn a_model_downloaded_outside_kravn_shows_up_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let models = Arc::new(Mutex::new(vec!["uno"]));
    let env = Env { home: dir.path().into(), path: vec![dir.path().into()], ollama_url: ollama(models.clone()).await };
    let (tx, mut rx) = unbounded_channel();
    let mut hub = Hub::new(env, "/no/existe".into(), dir.path().into(), tx);
    hub.look = Duration::from_millis(50);
    let list = async |rx: &mut UnboundedReceiver<Event>| loop {
        if let Event::Provider { status } = next(rx).await {
            if status.provider == ProviderId::Ollama {
                break status.models.into_iter().map(|m| m.id).collect::<Vec<_>>();
            }
        }
    };
    hub.handle(Request::ListModels { cwd: String::new() });
    assert_eq!(list(&mut rx).await, ["uno"]);
    // Sin cambios no se avisa nada.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(e) = rx.try_recv() {
        assert!(!matches!(e, Event::Provider { status } if status.provider == ProviderId::Ollama));
    }
    models.lock().unwrap().push("dos");
    assert_eq!(list(&mut rx).await.len(), 2);
    models.lock().unwrap().clear();
    assert!(list(&mut rx).await.is_empty());
}
