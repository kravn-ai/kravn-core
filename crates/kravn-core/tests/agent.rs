//! El agente con pantallas de verdad: cada una es el programa que abren el editor y el navegador.

mod support;

use std::process::Stdio;
use std::time::Duration;

use kravn_core::{agent, detect::Env};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const CORE: &str = env!("CARGO_BIN_EXE_kravn-core");

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        // La ruta de un socket tiene que ser corta.
        let dir = if cfg!(unix) { tempfile::tempdir_in("/tmp") } else { tempfile::tempdir() }.unwrap();
        support::fake(dir.path(), "claude", "claude", &dir.path().join("log"));
        std::fs::create_dir(dir.path().join("p")).unwrap();
        Home(dir)
    }

    /// Todo lo de esta computadora, con otra carpeta personal y el programa simulado primero.
    fn env(&self) -> std::collections::BTreeMap<String, String> {
        let home = self.0.path().display().to_string();
        let path = std::env::join_paths([self.0.path().to_path_buf()].into_iter().chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
        let mut all: std::collections::BTreeMap<_, _> = std::env::vars().filter(|(k, _)| !["HOME", "USERPROFILE", "PATH"].iter().any(|n| k.eq_ignore_ascii_case(n))).collect();
        all.extend([("HOME".into(), home.clone()), ("USERPROFILE".into(), home), ("PATH".into(), path.into_string().unwrap())]);
        all
    }

    fn data(&self) -> std::path::PathBuf {
        Env { home: self.0.path().into(), path: vec![], ollama_url: String::new() }.data()
    }

    fn screen(&self) -> Screen {
        let mut child = Command::new(CORE).env_clear().envs(self.env()).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let (to, from) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()).lines());
        Screen { child, to, from, cwd: self.0.path().join("p").display().to_string() }
    }

    fn hello(&self) -> agent::Hello {
        agent::Hello::new(CORE.into(), self.env())
    }

    /// Los agentes prendidos en esta carpeta.
    async fn pid(&self) -> u64 {
        let mut link = agent::connect(&self.data(), &agent::Hello { watch: true, ..self.hello() }).await.unwrap();
        let status: Value = serde_json::from_str(&link.rx.recv().await.unwrap()).unwrap();
        assert_eq!(status["type"], "status");
        std::fs::read_to_string(self.data().join("agent.pid")).unwrap().parse().unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // Solo si sigue prendido: el número pudo pasar a otro programa.
        let on = std::fs::File::open(self.data().join("agent.lock")).is_ok_and(|f| f.try_lock().is_err());
        if let Some(pid) = std::fs::read_to_string(self.data().join("agent.pid")).ok().filter(|p| on && *p != std::process::id().to_string()) {
            kill(pid.parse().unwrap());
        }
        // Que terminen los procesos de trabajo, que todavía escriben en la carpeta.
        std::thread::sleep(Duration::from_millis(900));
    }
}

fn kill(pid: u64) {
    let pid = pid.to_string();
    let (program, args) = if cfg!(windows) { ("taskkill", ["/F", "/PID", &pid]) } else { ("kill", ["-9", "--", &pid]) };
    std::process::Command::new(program).args(args).stdout(Stdio::null()).status().unwrap();
}

struct Screen {
    child: Child,
    to: ChildStdin,
    from: Lines<BufReader<ChildStdout>>,
    cwd: String,
}

impl Screen {
    async fn say(&mut self, v: Value) {
        self.to.write_all(format!("{v}\n").as_bytes()).await.unwrap();
    }

    async fn send(&mut self, text: &str) {
        self.say(json!({"type": "send", "chat": "c", "provider": "claude", "model": "opus", "mode": "ask", "effort": null, "ultracode": false, "cwd": self.cwd, "text": text, "attachments": [], "command": null})).await;
    }

    async fn open(&mut self) -> Value {
        self.say(json!({"type": "open_chat", "cwd": self.cwd, "chat": "c"})).await;
        self.until("history").await
    }

    /// El próximo de ese tipo.
    async fn until(&mut self, kind: &str) -> Value {
        let find = async {
            loop {
                let line = self.from.next_line().await.unwrap().expect("se cerró");
                let v: Value = serde_json::from_str(&line).unwrap();
                if v["type"] == kind {
                    return v;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(15), find).await.unwrap_or_else(|_| panic!("no llegó {kind}"))
    }

    async fn close(mut self) {
        drop(self.to);
        tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await.expect("no se cerró").unwrap();
    }
}

fn texts(history: &Value) -> Vec<String> {
    history["entries"].as_array().unwrap().iter().filter_map(|e| Some(e["text"].as_str().or(e["event"]["delta"].as_str())?.to_string())).collect()
}

/// Así se abre en Windows un servidor MCP que tiene su propia carpeta.
#[test]
fn a_program_runs_in_another_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("acá"), "").unwrap();
    let python = if cfg!(windows) { "python" } else { "python3" };
    let out = std::process::Command::new(CORE).arg("in").arg(dir.path()).args([python, "-c", "import os, sys; print(len(os.listdir())); sys.exit(3)"]).output().unwrap();
    assert_eq!((String::from_utf8_lossy(&out.stdout).trim(), out.status.code()), ("1", Some(3)));
}

#[tokio::test]
async fn work_goes_on_without_a_window_and_the_permission_waits() {
    let home = Home::new();
    let mut a = home.screen();
    a.send("permiso").await;
    let id = a.until("permission").await["id"].clone();
    a.close().await;
    let mut b = home.screen();
    let h = b.open().await;
    assert_eq!((h["running"].clone(), texts(&h)), (json!(true), vec!["permiso".into()]));
    assert_eq!(b.until("moded").await["mode"], "ask");
    assert_eq!(b.until("permission").await["id"], id);
    b.say(json!({"type": "decide", "chat": "c", "permission": id, "decision": "allow"})).await;
    assert_eq!(b.until("ended").await["outcome"], "completed");
    b.until("done").await;
    assert!(std::fs::read_to_string(home.0.path().join("log")).unwrap().contains("\"allow\""));
}

#[tokio::test]
async fn two_screens_show_the_same_conversation() {
    let home = Home::new();
    let (mut a, mut b) = (home.screen(), home.screen());
    a.send("buenas").await;
    a.until("done").await;
    assert_eq!(texts(&b.open().await), ["buenas", "hola"]);
    // Lo que se escribe en una aparece en la otra, con su respuesta.
    let image = json!({"type": "image", "name": "captura.png", "media_type": "image/png", "data": "iVBORw0KGgo="});
    let open = json!({"type": "file", "path": "/x/a.rs", "from": null, "to": null, "open": true});
    a.say(json!({"type": "send", "chat": "c", "provider": "claude", "model": "opus", "mode": "ask", "effort": null, "ultracode": false, "cwd": a.cwd, "text": "permiso", "attachments": [image, open], "command": null, "isolated": false})).await;
    let asked = b.until("asked").await;
    assert_eq!((asked["text"].clone(), asked["model"].clone()), (json!("permiso"), json!("opus")));
    // La otra pantalla ve la captura, y no el archivo que solo estaba abierto en el editor.
    assert_eq!(asked["attachments"], json!([image]));
    let id = b.until("permission").await["id"].clone();
    a.until("permission").await;
    b.say(json!({"type": "decide", "chat": "c", "permission": id, "decision": "allow"})).await;
    assert_eq!(a.until("settled").await["id"], id);
    a.until("done").await;
    b.until("done").await;
    a.say(json!({"type": "mode", "chat": "c", "mode": "bypass"})).await;
    assert_eq!(b.until("moded").await["mode"], "bypass");
    // Cerrarla en la que la empezó no la corta en la otra.
    a.close().await;
    b.send("otra").await;
    assert_eq!(b.until("text").await["delta"], "hola");
    b.until("done").await;
    assert_eq!(texts(&home.screen().open().await), ["buenas", "hola", "permiso", "otra", "hola"]);
}

#[tokio::test]
async fn signing_in_is_asked_again_if_its_process_is_gone() {
    let home = Home::new();
    let mut a = home.screen();
    async fn page(a: &mut Screen) -> String {
        loop {
            if let Some(url) = a.until("sign_in").await["step"]["url"].as_str() {
                return url.into();
            }
        }
    }
    a.say(json!({"type": "sign_in", "provider": "claude", "console": false})).await;
    let first = page(&mut a).await;
    kill(home.pid().await);
    // Sin que el usuario haga nada: la página de antes ya no sirve y hay una nueva.
    assert_ne!(page(&mut a).await, first);
    a.say(json!({"type": "cancel_sign_in", "provider": "claude"})).await;
    a.send("buenas").await;
    a.until("done").await;
    kill(home.pid().await);
    a.send("otra").await;
    let after = loop {
        let v: Value = serde_json::from_str(&a.from.next_line().await.unwrap().unwrap()).unwrap();
        if v["type"] == "sign_in" || v["type"] == "done" {
            break v["type"].clone();
        }
    };
    assert_eq!(after, "done", "si se canceló no se vuelve a pedir");
}

#[tokio::test]
async fn if_the_agent_dies_another_one_starts_and_nothing_is_lost() {
    let home = Home::new();
    let mut a = home.screen();
    a.send("buenas").await;
    a.until("done").await;
    let old = home.pid().await;
    kill(old);
    a.send("otra").await;
    a.until("done").await;
    assert_ne!(home.pid().await, old);
    assert_eq!(texts(&home.screen().open().await), ["buenas", "hola", "otra", "hola"]);
}

#[tokio::test]
async fn it_tells_what_is_going_on_and_can_be_turned_off() {
    let home = Home::new();
    let mut link = agent::connect(&home.data(), &agent::Hello { watch: true, ..home.hello() }).await.unwrap();
    let mut a = home.screen();
    a.send("permiso").await;
    a.until("permission").await;
    let mut find = async |want: fn(&agent::Status) -> bool| loop {
        let line = tokio::time::timeout(Duration::from_secs(10), link.rx.recv()).await.unwrap().unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        let all: Vec<agent::Status> = serde_json::from_value(v["chats"].clone()).unwrap();
        if all.iter().any(want) {
            return all;
        }
    };
    let all = find(|c| c.waiting && c.busy).await;
    assert_eq!((all[0].title.as_str(), all[0].cwd.as_str(), all[0].seen), ("permiso", a.cwd.as_str(), true));
    let old = home.pid().await;
    link.tx.send(json!({"type": "quit"}).to_string()).unwrap();
    // La pantalla deja de esperar y, al escribir de nuevo, lo vuelve a prender.
    a.until("done").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!agent::socket(&home.data()).exists());
    a.send("buenas").await;
    a.until("done").await;
    assert_ne!(home.pid().await, old);
}

#[tokio::test]
async fn a_newer_version_takes_over_without_cutting_the_work() {
    let home = Home::new();
    let data = home.data();
    let old = tokio::spawn({
        let data = data.clone();
        async move { agent::serve(&data, 1, CORE.into()).await }
    });
    while !agent::socket(&data).exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Una pantalla de la versión vieja, trabajando.
    let mut link = agent::connect(&data, &agent::Hello { build: 1, ..home.hello() }).await.unwrap();
    link.tx.send(json!({"type": "send", "chat": "v", "provider": "claude", "model": "opus", "mode": "ask", "effort": null, "ultracode": false, "cwd": home.0.path().join("p"), "text": "permiso", "attachments": [], "command": null}).to_string()).unwrap();
    let mut until = async |kind: &str| loop {
        let v: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(10), link.rx.recv()).await.unwrap().expect("se cortó")).unwrap();
        if v["type"] == kind {
            return v;
        }
    };
    let id = until("permission").await["id"].clone();
    let mut a = home.screen();
    a.send("buenas").await;
    a.until("done").await;
    assert_ne!(home.pid().await, std::process::id() as u64);
    link.tx.send(json!({"type": "decide", "chat": "v", "permission": id, "decision": "allow"}).to_string()).unwrap();
    until("done").await;
    tokio::time::timeout(Duration::from_secs(10), old).await.expect("el viejo no se cerró").unwrap().unwrap();
}

#[tokio::test]
async fn an_old_window_works_with_the_program_of_the_agent() {
    let home = Home::new();
    let mut a = home.screen();
    a.send("hola").await;
    a.until("done").await;
    // Una ventana que no se recargó después de una actualización: su programa todavía está, y es el de antes.
    let old = support::program(home.0.path(), "viejo", "import sys\nfor _ in sys.stdin: print('{\"type\": \"viejo\"}', flush=True)");
    let mut link = agent::connect(&home.data(), &agent::Hello { build: 1, exe: old, ..home.hello() }).await.unwrap();
    link.tx.send(json!({"type": "list_chats", "cwd": a.cwd}).to_string()).unwrap();
    loop {
        let v: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(10), link.rx.recv()).await.unwrap().expect("se cortó")).unwrap();
        assert_ne!(v["type"], "viejo", "la atiende el programa de la ventana");
        if v["type"] == "chats" {
            break;
        }
    }
}
