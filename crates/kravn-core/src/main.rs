//! Núcleo de Kravn: un JSON por línea en stdin y stdout.
//!
//! Sin argumentos es una pantalla: se conecta con el agente y, si no hay, lo prende. `agent` es el agente y `work`,
//! el que habla con los modelos para una pantalla. Los demás los usan los programas de los modelos.

use std::path::PathBuf;

use kravn_core::{agent, detect::Env, hub::Hub};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [mode, socket] = &args[..] {
        if mode == "agents" {
            let r = kravn_core::host::bridge(socket.as_ref()).await;
            // La lectura de stdin queda bloqueada en un hilo: hay que salir sin esperarla.
            std::process::exit(r.is_err() as i32);
        }
        if mode == "computer" {
            return kravn_computer::mcp::run(socket.as_ref());
        }
    }
    if let [mode, dir, program, rest @ ..] = &args[..] {
        if mode == "in" {
            // Un programa en otra carpeta: en Windows no hay una terminal común que lo haga.
            let program = program.to_str().and_then(|p| Env::from_system().find(p)).unwrap_or_else(|| program.into());
            let done = std::process::Command::new(program).args(rest).current_dir(dir).status()?;
            std::process::exit(done.code().unwrap_or(1));
        }
    }
    let env = Env::from_system();
    let data = env.data();
    match args.first().and_then(|a| a.to_str()) {
        Some("hook") => std::process::exit(kravn_core::guard::main().await),
        // La app de escritorio se compila aparte: se presenta con la versión del programa que trae.
        Some("version") => {
            println!("{}", agent::BUILD);
            return Ok(());
        }
        Some("agent") => return agent::serve(&data, agent::BUILD, std::env::current_exe()?).await,
        Some("work") => return work(env, data, input(), output()).await,
        _ => {}
    }
    let (mut from, to) = (input(), output());
    let left = agent::relay(&data, agent::Hello::from_here()?, &mut from, &to).await;
    if let Err(left) = left {
        // Sin agente se trabaja igual, como antes de que existiera.
        let (tx, rx) = unbounded_channel();
        left.into_iter().for_each(|l| drop(tx.send(l)));
        tokio::spawn(async move {
            while let Some(line) = from.recv().await {
                let _ = tx.send(line);
            }
        });
        let _ = to.send(serde_json::json!({"type": "connected", "worker": std::process::id()}).to_string());
        return work(env, data, rx, to).await;
    }
    std::process::exit(0);
}

fn input() -> UnboundedReceiver<String> {
    let (tx, rx) = unbounded_channel();
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    rx
}

fn output() -> UnboundedSender<String> {
    let (tx, mut rx) = unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(line) = rx.recv().await {
            // Si la pantalla se cerró, no hay quién lea, pero el trabajo sigue.
            if out.write_all(format!("{line}\n").as_bytes()).await.is_ok() {
                let _ = out.flush().await;
            }
        }
    });
    tx
}

async fn work(env: Env, data: PathBuf, mut from: UnboundedReceiver<String>, to: UnboundedSender<String>) -> anyhow::Result<()> {
    let engine = match std::env::var_os("KRAVN_ENGINE") {
        Some(p) => PathBuf::from(p),
        None => std::env::current_exe()?.with_file_name("engine").join(format!("bin/codex-app-server{}", std::env::consts::EXE_SUFFIX)),
    };
    let (tx, mut rx) = unbounded_channel();
    tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            let Ok(line) = serde_json::to_string(&e) else { continue };
            let _ = to.send(line);
        }
    });
    let mut hub = Hub::new(env, engine, data, tx);
    hub.archive_days = std::env::var("KRAVN_ARCHIVE_DAYS").ok().and_then(|d| d.parse().ok()).unwrap_or(0);
    while let Some(line) = from.recv().await {
        hub.handle_line(&line);
    }
    // Quien pedía se cerró: lo que esté en curso termina en segundo plano y se puede retomar al volver.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3 * 3600), hub.finish()).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    std::process::exit(0);
}
