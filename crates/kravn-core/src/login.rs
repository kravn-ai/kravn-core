//! Iniciar sesión desde el panel. Lo hace el programa oficial de cada empresa: Kravn lo abre, muestra su
//! dirección y le pasa el código si el usuario lo pega. No lee ni guarda claves.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use kravn_protocol::{Account, Event, ProviderId, SignInStep};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::detect::{find_antigravity, find_claude, find_codex, Env};
use crate::providers::Events;

/// Lo que se espera a que el usuario termine en el navegador.
const LIMIT: Duration = Duration::from_secs(15 * 60);

/// Entra o cambia de cuenta, y avisa cómo va. `console`: con la API de Anthropic en vez del plan.
pub async fn run(env: Env, provider: ProviderId, console: bool, events: Events, codes: UnboundedReceiver<String>) {
    let tell = |step| {
        let _ = events.send(Event::SignIn { provider, step });
    };
    tell(SignInStep::Waiting { url: None });
    let work = async {
        match provider {
            ProviderId::Ollama => ollama(&env, &tell).await,
            _ => program(&env, provider, console, &tell, codes).await,
        }
    };
    match tokio::time::timeout(LIMIT, work).await {
        Ok(Ok(())) => tell(SignInStep::Done),
        Ok(Err(e)) => tell(SignInStep::Failed { message: format!("{e:#}") }),
        Err(_) => tell(SignInStep::Failed { message: "Pasó demasiado tiempo sin que terminaras en el navegador".into() }),
    }
}

async fn program(env: &Env, provider: ProviderId, console: bool, tell: &impl Fn(SignInStep), mut codes: UnboundedReceiver<String>) -> Result<()> {
    let mut cmd = match provider {
        ProviderId::Claude => {
            let mut c = tokio::process::Command::new(find_claude(env).context("Claude Code no está instalado")?);
            c.args(["auth", "login"]).args(console.then_some("--console"));
            c
        }
        ProviderId::Antigravity => {
            let mut c = tokio::process::Command::new(find_antigravity(env).context("Antigravity CLI no está instalado")?);
            c.arg("login");
            c
        }
        _ => {
            let mut c = tokio::process::Command::new(find_codex(env).context("Codex no está instalado")?);
            c.arg("login");
            c
        }
    };
    crate::providers::claude::clean_env(&mut cmd);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().context("no se pudo iniciar el programa")?;
    let mut input = child.stdin.take().context("sin stdin")?;
    let (tx, mut output) = unbounded_channel();
    read(child.stdout.take().context("sin stdout")?, tx.clone());
    read(child.stderr.take().context("sin stdout")?, tx);
    let (mut said, mut shown) = (String::new(), false);
    let mut open = true;
    loop {
        tokio::select! {
            part = output.recv(), if open => match part {
                Some(part) => {
                    said.push_str(&part);
                    if let Some(url) = address(&said).filter(|_| !shown) {
                        shown = true;
                        tell(SignInStep::Waiting { url: Some(url) });
                    }
                }
                None => open = false,
            },
            Some(code) = codes.recv() => input.write_all(format!("{}\n", code.trim()).as_bytes()).await?,
            status = child.wait() => {
                while let Ok(Some(part)) = tokio::time::timeout(Duration::from_millis(200), output.recv()).await {
                    said.push_str(&part);
                }
                if status?.success() {
                    return Ok(());
                }
                let reason = said.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.contains("https://")).unwrap_or_default();
                bail!("{}", if reason.is_empty() { "No se pudo iniciar sesión" } else { reason });
            }
        }
    }
}

fn read(mut from: impl AsyncRead + Unpin + Send + 'static, to: UnboundedSender<String>) {
    tokio::spawn(async move {
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            if to.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() {
                break;
            }
        }
    });
}

/// La primera dirección, cuando ya llegó entera. La propia (`http://localhost…`) no sirve para abrirla a mano.
fn address(said: &str) -> Option<String> {
    let from = said.find("https://")?;
    let end = said[from..].find(|c: char| c.is_whitespace() || c.is_control())?;
    Some(said[from..from + end].into())
}

/// Ollama da una dirección y avisa que terminó cuando la cuenta ya aparece.
async fn ollama(env: &Env, tell: &impl Fn(SignInStep)) -> Result<()> {
    let (signed, url) = me(&env.ollama_url).await.context("Ollama no está en ejecución")?;
    if signed {
        return Ok(());
    }
    let url = url.filter(|u| u.starts_with("https://")).ok_or_else(|| anyhow!("Esta versión de Ollama no permite iniciar sesión"))?;
    let _ = crate::os::browse(&url).status().await;
    tell(SignInStep::Waiting { url: Some(url) });
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if me(&env.ollama_url).await.is_ok_and(|m| m.0) {
            return Ok(());
        }
    }
}

pub async fn antigravity(env: &Env) -> Option<Account> {
    let mut cmd = tokio::process::Command::new(find_antigravity(env)?);
    cmd.args(["login", "--status"]).current_dir(std::env::temp_dir()).stdin(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await.ok()?.ok()?;
    Some(Account { signed: out.status.success(), expires: None })
}

async fn me(url: &str) -> Result<(bool, Option<String>)> {
    let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build()?;
    let r = http.post(format!("{url}/api/me")).json(&json!({})).send().await?;
    match r.status().as_u16() {
        200 => Ok((true, None)),
        401 => Ok((false, r.json::<Value>().await.unwrap_or_default()["signin_url"].as_str().map(Into::into))),
        s => bail!("{s}"),
    }
}

/// Si hay una cuenta iniciada. `None`: no se pudo saber, y entonces no se le pide nada al usuario.
pub async fn claude(env: &Env) -> Option<Account> {
    let mut cmd = tokio::process::Command::new(find_claude(env)?);
    cmd.args(["auth", "status"]).stdin(Stdio::null()).kill_on_drop(true);
    crate::providers::claude::clean_env(&mut cmd);
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await.ok()?.ok()?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(Account { signed: v["loggedIn"].as_bool()?, expires: v["loginExpiresAt"].as_str().and_then(crate::outside::seconds) })
}

pub async fn ollama_account(url: &str) -> Option<Account> {
    me(url).await.ok().map(|(signed, _)| Account { signed, expires: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_taken_once_it_is_complete() {
        assert_eq!(address("Opening…\nhttps://claude.ai/oauth?a=1"), None);
        assert_eq!(address("Starting on http://localhost:1455.\nhttps://a.b/c?d=1\nPaste").as_deref(), Some("https://a.b/c?d=1"));
    }

    async fn try_with(script: &str, code: Option<&str>) -> Vec<SignInStep> {
        let home = tempfile::tempdir().unwrap();
        crate::support::program(home.path(), "claude", &format!("import sys, time\n{script}"));
        let env = Env { home: home.path().into(), path: vec![home.path().into()], ollama_url: String::new() };
        let ((events, mut seen), (tx, codes)) = (unbounded_channel(), unbounded_channel());
        if let Some(c) = code {
            tx.send(c.into()).unwrap();
        }
        run(env, ProviderId::Claude, false, events, codes).await;
        let mut all = vec![];
        while let Ok(Event::SignIn { step, .. }) = seen.try_recv() {
            all.push(step);
        }
        all
    }

    #[tokio::test]
    async fn the_official_program_gets_the_code_and_its_reason_is_shown() {
        let ok = try_with("print('Visit https://a.b/c ')\nprint('Paste code > ', end='', flush=True)\nc = input()\ntime.sleep(0.3)\nsys.exit(c != '123' or sys.argv[1:] != ['auth', 'login'])", Some(" 123 ")).await;
        assert_eq!(ok, [SignInStep::Waiting { url: None }, SignInStep::Waiting { url: Some("https://a.b/c".into()) }, SignInStep::Done]);
        let bad = try_with("print('https://a.b ', flush=True)\nsys.exit('Login failed: denied')", None).await;
        assert_eq!(bad.last(), Some(&SignInStep::Failed { message: "Login failed: denied".into() }));
    }
}
