mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use kravn_core::providers::{antigravity::Antigravity, claude::Claude, codex::{Codex, Launch}, Provider, Turn};
use kravn_protocol::{Decision, Event, Mode};
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

struct Rig { dir: tempfile::TempDir, p: Provider, rx: UnboundedReceiver<Event> }

/// Un ejecutable propio por prueba, para que cada una tenga su registro.
fn script(dir: &Path, kind: &str) -> PathBuf {
    support::fake(dir, kind, kind, &dir.join("log"))
}

fn rig(kind: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let bin = script(dir.path(), if kind == "local" { "codex" } else { kind });
    let (tx, rx) = unbounded_channel();
    let p = match kind {
        "codex" => Provider::Codex(Codex::new(Launch { bin, args: vec![], codex_home: None, model_provider: None }, tx, Default::default())),
        "local" => Provider::Codex(Codex::new(Launch { bin, args: vec![], codex_home: None, model_provider: Some("ollama".into()) }, tx, Default::default())),
        "agy" => Provider::Antigravity(Box::new(Antigravity::new(bin, dir.path().into(), tx, Default::default()))),
        _ => Provider::Claude(Claude::new(bin, dir.path().into(), tx, Default::default())),
    };
    Rig { dir, p, rx }
}

impl Rig {
    async fn say(&mut self, text: &str, mode: Mode, cwd: PathBuf) {
        self.p.send(Turn { chat: "c".into(), model: "m".into(), mode, cwd, text: text.into(), ..Turn::default() }).await.unwrap();
    }
    async fn ask(&mut self, text: &str) { let d = self.dir.path().into(); self.say(text, Mode::Ask, d).await }
    async fn next(&mut self) -> Event {
        tokio::time::timeout(Duration::from_secs(10), self.rx.recv()).await.expect("sin evento").unwrap()
    }
    async fn until_done(&mut self) -> Vec<Event> {
        let mut all = vec![];
        loop {
            let e = self.next().await;
            let done = matches!(e, Event::Done { .. });
            all.push(e);
            if done { return all; }
        }
    }
    fn log(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("log")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
    fn count(&self, method: &str) -> usize { self.log().iter().filter(|v| v["method"] == method).count() }
}

fn text(events: &[Event]) -> String {
    events.iter().filter_map(|e| if let Event::Text { delta, .. } = e { Some(delta.as_str()) } else { None }).collect()
}

#[tokio::test]
async fn codex_streams_text_and_finishes() {
    let mut r = rig("codex");
    r.ask("hola").await;
    assert_eq!(text(&r.until_done().await), "hola");
}

#[tokio::test]
async fn antigravity_keeps_one_conversation_with_what_the_user_chose() {
    let mut r = rig("agy");
    for mode in [Mode::Ask, Mode::Ask, Mode::Auto] {
        let d = r.dir.path().into();
        r.say("hola", mode, d).await;
        assert_eq!(text(&r.until_done().await), "hola");
    }
    assert_eq!((r.count("session/new"), r.count("session/prompt")), (1, 3));
    // Lo elegido se manda solo cuando cambia.
    let chosen: Vec<_> = r.log().iter().filter(|v| v["method"] == "session/set_config_option").map(|v| v["params"]["value"].as_str().unwrap().to_string()).collect();
    assert_eq!(chosen, ["m", "default", "auto"]);
    // Si el programa se cierra, el próximo pedido retoma la misma conversación.
    r.ask("morir").await;
    assert!(r.until_done().await.iter().any(|e| matches!(e, Event::Error { .. })));
    r.ask("hola").await;
    assert_eq!(text(&r.until_done().await), "hola");
    assert_eq!((r.count("session/new"), r.count("session/resume")), (1, 1));
}

#[tokio::test]
async fn antigravity_asks_and_obeys_the_answer() {
    let mut r = rig("agy");
    for (decision, expected) in [(Decision::Allow, "allow"), (Decision::Deny, "deny")] {
        r.ask("permiso").await;
        let Event::Permission { id, title, files, .. } = r.next().await else { panic!() };
        assert_eq!((title.as_str(), files[0].after.as_str()), ("Escribir a.txt", "ñ"));
        r.p.decide("otro", Decision::Allow).unwrap();
        r.p.decide(&id, decision).unwrap();
        r.until_done().await;
        assert_eq!(r.log().last().unwrap()["result"]["outcome"]["optionId"], expected);
    }
    r.ask("pregunta").await;
    let Event::Question { id, questions, .. } = r.next().await else { panic!() };
    assert_eq!(questions[0].options[0].label, "Rojo");
    r.p.answer(&id, Some(&[vec!["Rojo".into()]])).unwrap();
    r.until_done().await;
    assert_eq!(r.log().last().unwrap()["result"], json!({"action": "accept", "content": {"q1": "1"}}));
}

#[tokio::test]
async fn antigravity_reads_what_is_added_and_can_be_stopped() {
    let mut r = rig("agy");
    r.ask("largo").await;
    assert!(r.p.steer("y esto").await);
    let events = r.until_done().await;
    assert_eq!((text(&events).as_str(), events.iter().filter(|e| matches!(e, Event::Done { .. })).count()), ("hola", 1));
    assert!(!r.p.steer("tarde").await, "ya no hay quién lo lea");
    r.ask("largo").await;
    r.p.stop().unwrap();
    assert!(!r.until_done().await.iter().any(|e| matches!(e, Event::Error { .. })));
    r.ask("sin cuenta").await;
    assert!(r.until_done().await.iter().any(|e| matches!(e, Event::SignedOut { .. })));
}

#[tokio::test]
async fn repeating_the_same_action_stops_the_turn() {
    let mut r = rig("codex");
    // Cinco veces, dos turnos seguidos: la cuenta empieza de nuevo en cada pedido.
    for _ in 0..2 {
        r.ask("repetir 5").await;
        assert!(!r.until_done().await.iter().any(|e| matches!(e, Event::Error { .. })));
    }
    r.ask("repetir 6").await;
    let events = r.until_done().await;
    assert!(events.iter().any(|e| matches!(e, Event::Error { message, .. } if message.contains("repitió"))), "{events:?}");
    let stop = r.log().into_iter().find(|v| v["method"] == "turn/interrupt").unwrap();
    assert_eq!(stop["params"], json!({"threadId": "t1", "turnId": "u1"}));
}

#[tokio::test]
async fn codex_second_message_reuses_thread() {
    let mut r = rig("codex");
    for _ in 0..2 { r.ask("hola").await; r.until_done().await; }
    assert_eq!((r.count("thread/start"), r.count("turn/start")), (1, 2));
}

#[tokio::test]
async fn codex_approval_waits_for_user() {
    let mut r = rig("codex");
    r.ask("permiso").await;
    let Event::Permission { id, detail, .. } = r.next().await else { panic!() };
    assert_eq!(detail, "rm x");
    r.p.decide("otro", Decision::Allow).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!r.log().iter().any(|v| v["id"] == 77), "respondió antes de tiempo");
    r.p.decide(&id, Decision::Deny).unwrap();
    r.until_done().await;
    assert!(r.log().contains(&json!({"id": 77, "result": {"decision": "decline"}})));
}

#[tokio::test]
async fn codex_death_reports_error_and_recovers() {
    let mut r = rig("codex");
    r.ask("morir").await;
    assert!(r.until_done().await.iter().any(|e| matches!(e, Event::Error { .. })));
    r.ask("hola").await;
    assert_eq!(text(&r.until_done().await), "hola");
    assert_eq!(r.count("thread/resume"), 1);
}

async fn claude_decision(d: Decision) -> Value {
    let mut r = rig("claude");
    r.ask("permiso").await;
    let Event::Permission { id, .. } = r.next().await else { panic!() };
    r.p.decide(&id, d).unwrap();
    r.until_done().await;
    r.log().into_iter().find(|v| v["type"] == "control_response").unwrap()["response"]["response"].clone()
}

#[tokio::test]
async fn claude_allow_echoes_original_input() {
    assert_eq!(claude_decision(Decision::Allow).await, json!({"behavior": "allow", "updatedInput": {"file_path": "a.txt", "content": "ñ"}}));
}

#[tokio::test]
async fn claude_deny_sends_message() {
    assert_eq!(claude_decision(Decision::Deny).await, json!({"behavior": "deny", "message": "El usuario rechazó esta acción."}));
}

#[tokio::test]
async fn claude_works_in_path_with_spaces_and_accents() {
    let mut r = rig("claude");
    let cwd = r.dir.path().join("mi proyecto ñandú");
    std::fs::create_dir(&cwd).unwrap();
    r.say("hola", Mode::Ask, cwd).await;
    r.until_done().await;
    assert!(r.log()[0]["cwd"].as_str().unwrap().ends_with("mi proyecto ñandú"));
}

#[tokio::test]
async fn claude_keeps_answering_after_a_suggestion() {
    let mut r = rig("claude");
    for _ in 0..2 {
        r.ask("hola").await;
        tokio::time::timeout(std::time::Duration::from_secs(10), r.until_done()).await.expect("quedó congelado");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn claude_mode_change_restarts_with_resume() {
    let mut r = rig("claude");
    r.ask("hola").await;
    r.until_done().await;
    let d = r.dir.path().into();
    r.say("hola", Mode::Plan, d).await;
    r.until_done().await;
    let starts: Vec<Value> = r.log().into_iter().filter(|v| v.get("start").is_some()).collect();
    assert_eq!(starts.len(), 2);
    let args = starts[1]["start"].to_string();
    assert!(args.contains(r#""--resume","s1""#) && args.contains(r#""plan""#), "{args}");
}

#[tokio::test]
async fn bypass_reaches_both_programs_and_only_when_chosen() {
    let mut r = rig("claude");
    let d: std::path::PathBuf = r.dir.path().into();
    r.say("hola", Mode::Ask, d.clone()).await;
    r.until_done().await;
    r.say("hola", Mode::Bypass, d).await;
    r.until_done().await;
    let starts: Vec<String> = r.log().iter().filter_map(|v| v.get("start")).map(|v| v.to_string()).collect();
    assert!(!starts[0].contains("skip-permissions"), "{starts:?}");
    assert!(starts[1].contains("bypassPermissions") && starts[1].contains("--allow-dangerously-skip-permissions"), "{starts:?}");

    let mut r = rig("codex");
    let d = r.dir.path().into();
    r.say("hola", Mode::Bypass, d).await;
    r.until_done().await;
    let log = r.log();
    let p = &log.iter().find(|v| v["method"] == "turn/start").unwrap()["params"];
    assert_eq!((&p["approvalPolicy"], &p["sandboxPolicy"]["type"]), (&json!("never"), &json!("dangerFullAccess")));
}

#[tokio::test]
async fn claude_receives_effort_and_ultracode() {
    let mut r = rig("claude");
    let turn = Turn { chat: "c".into(), model: "m".into(), cwd: r.dir.path().into(), text: "hola".into(), effort: Some("max".into()), ultracode: true, ..Turn::default() };
    r.p.send(turn).await.unwrap();
    r.until_done().await;
    let args = r.log()[0]["start"].to_string();
    assert!(args.contains(r#""--effort","max""#) && args.contains("ultracode"), "{args}");
}

#[tokio::test]
async fn codex_receives_effort_skill_and_image() {
    use kravn_protocol::{Attachment, Command};
    let mut r = rig("codex");
    let turn = Turn {
        chat: "c".into(), model: "m".into(), cwd: r.dir.path().into(), text: "hola".into(), effort: Some("ultra".into()),
        attachments: vec![Attachment::Image { name: "a".into(), media_type: "image/png".into(), data: "aG9sYQ==".into() }],
        command: Some(Command { name: "pdf".into(), description: String::new(), hint: String::new(), path: Some("/s/SKILL.md".into()), source: String::new(), inject: false, workflow: false }),
        ..Turn::default()
    };
    r.p.send(turn).await.unwrap();
    r.until_done().await;
    let log = r.log();
    let p = &log.iter().find(|v| v["method"] == "turn/start").unwrap()["params"];
    assert_eq!(p["effort"], "ultra");
    assert_eq!(p["input"][1], json!({"type": "skill", "name": "pdf", "path": "/s/SKILL.md"}));
    assert_eq!(std::fs::read(p["input"][2]["path"].as_str().unwrap()).unwrap(), b"hola");
}

#[tokio::test]
async fn context_goes_where_each_model_can_read_it() {
    for kind in ["codex", "local"] {
        let mut r = rig(kind);
        for text in ["uno", "dos"] {
            let context = kravn_core::context::Context { text: "REGLA".into(), ..Default::default() };
            r.p.send(Turn { chat: "c".into(), cwd: r.dir.path().into(), text: text.into(), context, ..Turn::default() }).await.unwrap();
            r.until_done().await;
        }
        let log = r.log();
        let start = log.iter().find(|v| v["method"] == "thread/start").unwrap();
        let turns: Vec<&Value> = log.iter().filter(|v| v["method"] == "turn/start").map(|v| &v["params"]["input"]).collect();
        if kind == "codex" {
            assert_eq!(start["params"]["developerInstructions"], "REGLA");
            assert_eq!(turns[0][0]["text"], "uno");
        } else {
            // Ollama descarta `developer`: va una sola vez, antes del pedido.
            assert!(start["params"]["developerInstructions"].is_null());
            assert!(turns[0][0]["text"].as_str().unwrap().contains("REGLA"));
            assert_eq!(turns[0][1]["text"], "uno");
        }
        assert_eq!(turns[1][0]["text"], "dos");
    }
}

/// En el chat del navegador y en los de la app no hay terminal: el modelo no tiene que verla.
#[tokio::test]
async fn where_the_terminal_is_forbidden_it_is_not_offered() {
    for sealed in [true, false] {
        let mut r = rig("local");
        let project = r.dir.path().join("chat");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::write(project.join(".claude/settings.json"), if sealed { r#"{"permissions":{"deny":["Bash"]}}"# } else { "{}" }).unwrap();
        let guard = kravn_core::guard::Guard { socket: r.dir.path().join("s"), project: project.clone() };
        r.p.send(Turn { chat: "c".into(), cwd: project, text: "hola".into(), guard: Some(guard), ..Turn::default() }).await.unwrap();
        r.until_done().await;
        let log = r.log();
        let start = log.iter().find(|v| v["method"] == "thread/start").unwrap();
        assert_eq!(start["params"]["config"]["features"]["shell_tool"] == false, sealed, "{start}");
    }
}

/// El usuario pasa a "Sin permisos" con un permiso esperando: se aprueba ese y los que siguen, sin preguntar más.
#[tokio::test]
async fn a_new_mode_reaches_the_answer_in_progress() {
    for kind in ["claude", "codex"] {
        let mut r = rig(kind);
        r.ask("dos permisos").await;
        let Event::Permission { id, .. } = r.next().await else { panic!() };
        let changed = r.p.set_mode(Mode::Bypass);
        assert!(changed.applied && changed.settled == [id], "{kind}");
        assert!(!r.until_done().await.iter().any(|e| matches!(e, Event::Permission { .. })), "{kind}");
        let log = r.log();
        if kind == "codex" {
            assert!(log.contains(&json!({"id": 77, "result": {"decision": "accept"}})) && log.contains(&json!({"id": 78, "result": {"decision": "accept"}})), "{log:?}");
            continue;
        }
        assert!(log.iter().any(|v| v["request"] == json!({"subtype": "set_permission_mode", "mode": "acceptEdits"})), "{log:?}");
        assert_eq!(log.iter().filter(|v| v["response"]["response"]["behavior"] == "allow").count(), 2);
        // Lo aprobado así dura esa respuesta: con otro modo, vuelve a preguntar.
        let d = r.dir.path().into();
        r.say("permiso", Mode::AcceptEdits, d).await;
        assert!(matches!(r.next().await, Event::Permission { .. }));
    }
}

#[tokio::test]
async fn a_rule_that_asks_still_asks_without_permissions() {
    let mut r = rig("claude");
    std::fs::create_dir(r.dir.path().join(".claude")).unwrap();
    std::fs::write(r.dir.path().join(".claude/settings.json"), r#"{"permissions":{"ask":["Bash(rm:*)"]}}"#).unwrap();
    r.ask("dos permisos").await;
    assert!(matches!(r.next().await, Event::Permission { .. }));
    assert_eq!(r.p.set_mode(Mode::Bypass).settled, ["r1"]);
    let Event::Permission { detail, .. } = r.next().await else { panic!() };
    assert_eq!(detail, "rm x");
}

/// Codex no endurece los permisos de una respuesta en curso: hay que decirlo.
#[tokio::test]
async fn codex_says_when_a_mode_has_to_wait() {
    let mut r = rig("codex");
    r.ask("permiso").await;
    r.next().await;
    let edits = r.p.set_mode(Mode::AcceptEdits);
    assert!(edits.applied && edits.settled.is_empty(), "un comando no es una edición");
    assert!(!r.p.set_mode(Mode::Plan).applied);
    assert!(r.p.set_mode(Mode::Ask).applied);
    let mut r = rig("codex");
    let d = r.dir.path().into();
    r.say("permiso", Mode::Bypass, d).await;
    assert!(!r.p.set_mode(Mode::Ask).applied);
}

#[tokio::test]
async fn a_command_brings_what_it_is_for_and_what_it_returned() {
    let steps = |all: Vec<Event>| -> Vec<(String, String, String)> {
        all.into_iter().filter_map(|e| if let Event::Tool { detail, about, output, done: true, .. } = e { Some((detail, about, output)) } else { None }).collect()
    };
    let own = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    let mut r = rig("claude");
    r.ask("comandos").await;
    // Lo que leyó de un archivo no se repite; por qué falló, sí.
    assert_eq!(steps(r.until_done().await), [own("ls", "Ver la carpeta", "uno\ndos"), own("", "", ""), own("", "", "no existe")]);
    let mut r = rig("codex");
    r.ask("repetir 1").await;
    assert_eq!(steps(r.until_done().await), [own("echo x", "", "0")]);
}

fn helpers(events: &[Event]) -> Vec<(String, String, bool, bool)> {
    events.iter().filter_map(|e| if let Event::Tool { title, detail, done, ok, .. } = e { title.starts_with("Agente ").then(|| (title.clone(), detail.clone(), *done, *ok)) } else { None }).collect()
}

#[tokio::test]
async fn agents_opened_by_codex_have_their_own_line_and_do_not_end_the_answer() {
    let mut r = rig("codex");
    r.ask("agentes").await;
    let mut seen = vec![];
    let id = loop {
        match r.next().await {
            Event::Permission { id, title, .. } => {
                assert_eq!(title, "parte h2: Ejecutar comando");
                break id;
            }
            Event::Done { .. } => panic!("terminó con el agente"),
            e => seen.push(e),
        }
    };
    assert_eq!(text(&seen), "", "lo que escribe un agente no es la respuesta");
    let all = helpers(&seen);
    assert!(all.contains(&("Agente parte h1 · gpt".into(), "· $ ls\n\nlisto h1".into(), true, true)), "{all:?}");
    r.p.decide(&id, Decision::Allow).unwrap();
    // El otro seguía cuando terminó la respuesta: nadie lo iba a leer.
    let end = r.until_done().await;
    assert!(matches!(&helpers(&end)[..], [(title, _, true, false)] if title == "Agente parte h2 · gpt"), "{end:?}");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(r.log().iter().any(|v| v["method"] == "turn/interrupt" && v["params"] == json!({"threadId": "h2", "turnId": "u-h2"})));
}

#[tokio::test]
async fn claude_is_not_done_while_its_agents_work() {
    let mut r = rig("claude");
    r.ask("agentes").await;
    let mut seen = vec![];
    while !matches!(helpers(&seen).last(), Some((_, _, true, _))) {
        seen.push(r.next().await);
    }
    assert!(helpers(&seen).contains(&("Agente Parte a1 · general-purpose".into(), "hacé a1\n\n· $ ls\n\nlisto a1".into(), true, true)), "{seen:?}");
    assert!(!seen.iter().any(|e| matches!(e, Event::Tool { title, .. } if title == "Ejecutar comando")), "los pasos van en la línea del agente");
    assert!(tokio::time::timeout(Duration::from_millis(300), r.rx.recv()).await.is_err(), "todavía trabaja el otro");
    // Mientras tanto se le puede escribir.
    assert!(r.p.steer("sigue").await);
    let end = r.until_done().await;
    assert_eq!((helpers(&end).len(), text(&end).as_str()), (1, "hola"));
}

#[tokio::test]
async fn claude_waits_for_an_agent_it_resumed() {
    let mut r = rig("claude");
    let agents = r.dir.path().join(".claude/projects/x/s1/subagents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("agent-t9.meta.json"), r#"{"toolUseId":"a9"}"#).unwrap();
    std::fs::write(r.dir.path().join(".claude/projects/x/s1.jsonl"), "").unwrap();
    r.ask("retomá").await;
    let all = r.until_done().await;
    assert_eq!(helpers(&all).last().unwrap(), &("Agente Parte 9 · general-purpose".into(), "seguí\n\n· $ ls".into(), true, true), "{all:?}");
    let ended = all.iter().position(|e| matches!(e, Event::Tool { id, done: true, .. } if id == "agent-m1")).unwrap();
    assert!(all[ended..].iter().any(|e| matches!(e, Event::Text { .. })), "terminó antes que su agente");
}

#[tokio::test]
async fn claude_learns_which_agents_were_cut() {
    let mut r = rig("claude");
    r.ask("hola").await;
    r.until_done().await;
    let project = r.dir.path().join(".claude/projects/x");
    std::fs::create_dir_all(&project).unwrap();
    let launched = json!({"type": "user", "toolUseResult": {"status": "async_launched", "agentId": "t7", "description": "Motores"}, "message": {"content": []}});
    std::fs::write(project.join("s1.jsonl"), format!("{launched}\n")).unwrap();
    // Otro modo reinicia el programa y retoma la conversación.
    let cwd = r.dir.path().to_path_buf();
    r.say("cortados", Mode::Plan, cwd).await;
    let all = r.until_done().await;
    assert_eq!(text(&all), "hola", "se dio por terminado antes de contestar");
    assert_eq!(helpers(&all).last().map(|h| (h.0.as_str(), h.2, h.3)), Some(("Agente Motores · Claude", true, false)));
    let asked = r.log().into_iter().rev().find(|v| v["type"] == "user").unwrap();
    let last = asked["message"]["content"].as_array().unwrap().last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains("«Motores» (t7)") && last.contains("no los esperes"), "{last}");
}

#[tokio::test]
async fn stopping_claude_ends_its_agents() {
    let mut r = rig("claude");
    r.ask("agentes").await;
    let mut seen = vec![];
    while !matches!(helpers(&seen).last(), Some((_, _, true, _))) {
        seen.push(r.next().await);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.p.stop().unwrap();
    let end = r.until_done().await;
    assert!(matches!(&helpers(&end)[..], [(_, _, true, false)]), "{end:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(r.log().iter().any(|v| v["request"] == json!({"subtype": "stop_task", "task_id": "ta2"})));
    assert!(r.rx.try_recv().is_err(), "siguió después de frenarlo");
    r.ask("hola").await;
    assert_eq!(text(&r.until_done().await), "hola");
}
