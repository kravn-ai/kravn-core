//! Detecta qué programas de IA hay instalados y qué modelos ofrece cada uno.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use kravn_protocol::{Account, Command, ModelInfo, ProviderId, ProviderStatus};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::os;

const LIMIT: Duration = Duration::from_secs(5);
/// Los programas cargan plugins y skills al iniciar.
const PROGRAM_LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    pub path: Vec<PathBuf>,
    pub ollama_url: String,
}

impl Env {
    pub fn from_system() -> Self {
        let path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        Env {
            home: os::home(),
            path,
            // Las pruebas del paquete ponen uno simulado.
            ollama_url: std::env::var("KRAVN_OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into()),
        }
    }

    /// Donde Kravn guarda lo suyo.
    pub fn data(&self) -> PathBuf {
        self.home.join(os::DATA)
    }

    /// El editor abierto desde el escritorio no hereda el PATH de la terminal,
    /// por eso se agregan las ubicaciones habituales.
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let mut dirs = self.path.clone();
        dirs.push(self.home.join(".local/bin"));
        if cfg!(windows) {
            dirs.push(self.home.join("AppData/Roaming/npm"));
            dirs.push(self.home.join("AppData/Local/Microsoft/WinGet/Links"));
        } else {
            dirs.push("/opt/homebrew/bin".into());
            dirs.push("/usr/local/bin".into());
            dirs.extend(newest_first(&self.home.join(".local/share/mise/installs/node"), "").into_iter().map(|d| d.join("bin")));
        }
        dirs.into_iter().flat_map(|d| os::PROGRAM.iter().map(move |end| d.join(format!("{name}{end}")))).find(|p| p.is_file()).map(|p| native(&p).unwrap_or(p))
    }

    fn extensions(&self, prefix: &str) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = [".vscode/extensions", ".rscode/extensions", ".vscode-server/extensions"]
            .iter()
            .flat_map(|d| newest_first(&self.home.join(d), prefix))
            .collect();
        all.sort_by_key(|p| std::cmp::Reverse(version(p, prefix)));
        all
    }
}

/// npm deja en Windows un `.cmd` que abre el programa verdadero, y a un `.cmd` no se le puede pasar cualquier texto.
fn native(shim: &Path) -> Option<PathBuf> {
    let modules = shim.with_extension("cmd").is_file().then(|| shim.parent())??.join("node_modules");
    let (npm, target) = if cfg!(target_arch = "aarch64") { ("arm64", "aarch64") } else { ("x64", "x86_64") };
    let codex = format!("@openai/codex-win32-{npm}/vendor/{target}-pc-windows-msvc/bin/codex.exe");
    let all = match shim.file_stem()?.to_str()? {
        "claude" => vec![modules.join("@anthropic-ai/claude-code/bin/claude.exe")],
        "codex" => vec![modules.join("@openai/codex/node_modules").join(&codex), modules.join(&codex)],
        _ => vec![],
    };
    all.into_iter().find(|p| p.is_file())
}

fn version(path: &Path, prefix: &str) -> Vec<u64> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let rest = name.strip_prefix(prefix).unwrap_or(&name);
    rest.split('-').next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

fn newest_first(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
        .map(|e| e.path())
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(version(p, prefix)));
    found
}

/// La versión más nueva entre la terminal y las extensiones: trae los modelos más recientes.
pub fn find_claude(env: &Env) -> Option<PathBuf> {
    let prefix = "anthropic.claude-code-";
    let bundled = env.extensions(prefix).into_iter().find(|d| d.join(CLAUDE_BIN).is_file());
    let installed = env.find("claude");
    match (installed, bundled) {
        (Some(bin), Some(ext)) => Some(if version(&ext, prefix) > program_version(&bin) { ext.join(CLAUDE_BIN) } else { bin }),
        (bin, ext) => bin.or(ext.map(|d| d.join(CLAUDE_BIN))),
    }
}

const CLAUDE_BIN: &str = if cfg!(windows) { "resources/native-binary/claude.exe" } else { "resources/native-binary/claude" };

fn program_version(bin: &Path) -> Vec<u64> {
    let out = std::process::Command::new(bin).arg("--version").stdin(Stdio::null()).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.split_whitespace().next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// Dentro de la extensión de OpenAI, que usa los mismos nombres de sistema que Rust.
fn codex_bin() -> String {
    use std::env::consts::{ARCH, EXE_SUFFIX, OS};
    format!("bin/{OS}-{ARCH}/codex{EXE_SUFFIX}")
}

/// Antigravity CLI. La app de escritorio sola no alcanza: no trae el programa que otros pueden usar.
pub fn find_antigravity(env: &Env) -> Option<PathBuf> {
    env.find("agy").or_else(|| Some(env.home.join("AppData/Local/agy/bin/agy.exe")).filter(|p| cfg!(windows) && p.is_file()))
}

pub fn find_codex(env: &Env) -> Option<PathBuf> {
    env.find("codex").or_else(|| {
        env.extensions("openai.chatgpt-").into_iter().map(|d| d.join(codex_bin())).find(|p| p.is_file())
    })
}

fn available(provider: ProviderId, models: Vec<ModelInfo>, commands: Vec<Command>) -> ProviderStatus {
    ProviderStatus { provider, available: true, reason: None, models, commands, account: None }
}

fn missing(provider: ProviderId, reason: impl Into<String>) -> ProviderStatus {
    ProviderStatus { provider, available: false, reason: Some(reason.into()), models: vec![], commands: vec![], account: None }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Into::into)).collect()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

/// Envía `messages` y devuelve las respuestas para las que `pick` da un valor, hasta juntar `n`.
pub(crate) async fn query(mut cmd: tokio::process::Command, messages: Vec<Value>, n: usize, pick: impl Fn(&Value) -> bool) -> Result<Vec<Value>> {
    let run = async {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
        let mut stdin = child.stdin.take().context("sin stdin")?;
        let mut lines = BufReader::new(child.stdout.take().context("sin stdout")?).lines();
        for m in messages {
            stdin.write_all(format!("{m}\n").as_bytes()).await?;
        }
        let mut found = vec![];
        while found.len() < n {
            let line = lines.next_line().await?.context("se cerró sin contestar")?;
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if pick(&v) {
                    found.push(v);
                }
            }
        }
        Ok(found)
    };
    tokio::time::timeout(PROGRAM_LIMIT, run).await.map_err(|_| anyhow!("tardó demasiado en responder"))?
}

pub async fn claude(env: &Env, cwd: &Path) -> ProviderStatus {
    let id = ProviderId::Claude;
    let Some(bin) = find_claude(env) else { return missing(id, "Claude Code no está instalado") };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--permission-prompt-tool", "stdio"]);
    cmd.current_dir(cwd);
    crate::providers::claude::clean_env(&mut cmd);
    let ask = json!({"type": "control_request", "request_id": "kravn-init", "request": {"subtype": "initialize"}});
    let (answer, account) = tokio::join!(query(cmd, vec![ask], 1, |v| v["type"] == "control_response"), crate::login::claude(env));
    let status = match answer {
        Ok(r) => {
            let (models, mut commands) = parse_claude(&r[0]["response"]["response"]);
            let paths = crate::skills::claude_paths(&env.home, cwd);
            commands.iter_mut().for_each(|c| {
                c.path = paths.get(&c.name).cloned();
                c.workflow = c.path.as_ref().is_some_and(|p| crate::skills::needs_workflow(p.as_ref()));
            });
            if models.is_empty() { missing(id, "Claude Code no informó modelos. Revisá que hayas iniciado sesión") } else { available(id, models, commands) }
        }
        Err(e) => missing(id, format!("Claude Code: {e}")),
    };
    ProviderStatus { account, ..status }
}

fn parse_claude(r: &Value) -> (Vec<ModelInfo>, Vec<Command>) {
    let models = r["models"].as_array().into_iter().flatten().filter(|m| m["value"] != "default");
    let models = models
        .map(|m| {
            let efforts = strings(&m["supportedEffortLevels"]);
            ModelInfo {
                provider: ProviderId::Claude,
                id: text(&m["value"]),
                label: claude_label(&text(&m["displayName"]), &text(&m["resolvedModel"])),
                tools: true,
                images: true,
                ultracode: efforts.iter().any(|e| e == "xhigh"),
                efforts,
                default_effort: None,
                small: false,
            }
        })
        .collect();
    let commands = r["commands"].as_array().into_iter().flatten().filter(|c| !text(&c["name"]).starts_with("__"));
    let commands = commands
        .map(|c| Command { name: text(&c["name"]), description: text(&c["description"]), hint: text(&c["argumentHint"]), path: None, source: "Claude".into(), inject: false, workflow: false })
        .collect();
    (models, commands)
}

/// "Opus" y "claude-opus-5-5" → "Opus 5.5".
fn claude_label(name: &str, resolved: &str) -> String {
    let numbers: Vec<&str> = resolved.split('-').filter(|p| p.len() < 4 && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).collect();
    if numbers.is_empty() || name.contains(|c: char| c.is_ascii_digit()) { name.into() } else { format!("{name} {}", numbers.join(".")) }
}

pub async fn codex(env: &Env, cwd: &Path) -> ProviderStatus {
    let id = ProviderId::Codex;
    let Some(bin) = find_codex(env) else { return missing(id, "Codex no está instalado") };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("app-server");
    let mut account = None;
    let status = match ask_codex(cmd, cwd, &mut account).await {
        Ok((models, _)) if models.is_empty() => missing(id, "Codex no informó modelos. Revisá que hayas iniciado sesión"),
        Ok((models, commands)) => available(id, models, commands),
        Err(e) => missing(id, format!("Codex: {e}")),
    };
    ProviderStatus { account, ..status }
}

async fn ask_codex(mut cmd: tokio::process::Command, cwd: &Path, account: &mut Option<Account>) -> Result<(Vec<ModelInfo>, Vec<Command>)> {
    cmd.current_dir(cwd);
    let client = json!({"name": "kravn-code", "title": "Kravn Code", "version": env!("CARGO_PKG_VERSION")});
    let messages = vec![
        json!({"id": 1, "method": "initialize", "params": {"clientInfo": client}}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "model/list", "params": {}}),
        json!({"id": 3, "method": "skills/list", "params": {"cwds": [cwd]}}),
        json!({"id": 4, "method": "account/read", "params": {}}),
    ];
    let mut r = query(cmd, messages, 3, |v| v.get("method").is_none() && v["id"].as_u64().is_some_and(|i| i > 1)).await?;
    r.sort_by_key(|v| v["id"].as_u64());
    if let Some(needed) = r[2]["result"]["requiresOpenaiAuth"].as_bool() {
        *account = Some(Account { signed: !needed || r[2]["result"]["account"].is_object(), expires: None });
    }
    if let Some(e) = r[0]["error"]["message"].as_str() {
        return Err(anyhow!("{e}"));
    }
    let models = r[0]["result"]["data"].as_array().into_iter().flatten();
    let models = models
        // `ollama launch` agrega sus modelos al catálogo de Codex: no son de la cuenta de OpenAI.
        .filter(|m| m["hidden"] != true && !text(&m["model"]).ends_with(":cloud"))
        .map(|m| ModelInfo {
            provider: ProviderId::Codex,
            id: text(&m["model"]),
            label: m["displayName"].as_str().map_or_else(|| text(&m["model"]), Into::into),
            tools: true,
            images: strings(&m["inputModalities"]).iter().any(|i| i == "image"),
            efforts: m["supportedReasoningEfforts"].as_array().into_iter().flatten().map(|e| text(&e["reasoningEffort"])).collect(),
            default_effort: m["defaultReasoningEffort"].as_str().map(Into::into),
            ultracode: false,
            small: false,
        })
        .collect();
    let skills = r[1]["result"]["data"].as_array().into_iter().flatten().flat_map(|d| d["skills"].as_array().into_iter().flatten());
    let commands = skills
        .filter(|s| s["enabled"] != false)
        .map(|s| Command { name: text(&s["name"]), description: text(&s["description"]), hint: String::new(), path: s["path"].as_str().map(Into::into), source: "Codex".into(), inject: false, workflow: s["path"].as_str().is_some_and(|p| crate::skills::needs_workflow(p.as_ref())) })
        .collect();
    Ok((models, commands))
}

pub async fn antigravity(env: &Env, cwd: &Path) -> ProviderStatus {
    let id = ProviderId::Antigravity;
    let Some(bin) = find_antigravity(env) else { return missing(id, "Antigravity CLI no está instalado") };
    let mut cmd = tokio::process::Command::new(bin);
    // En otra carpeta: solo hace falta la lista de la cuenta.
    cmd.arg("models").current_dir(std::env::temp_dir()).stdin(Stdio::null()).kill_on_drop(true);
    let (said, account) = tokio::join!(tokio::time::timeout(PROGRAM_LIMIT, cmd.output()), crate::login::antigravity(env));
    let models = said.ok().and_then(Result::ok).map_or(vec![], |o| parse_antigravity(&String::from_utf8_lossy(&o.stdout)));
    let status = if models.is_empty() {
        missing(id, "Antigravity no informó modelos. Revisá que hayas iniciado sesión")
    } else {
        let mut commands = crate::skills::scan(&env.home, cwd);
        commands.retain(|c| c.source == "Antigravity");
        available(id, models, commands)
    };
    ProviderStatus { account, ..status }
}

/// "gemini-pro-high⇥Gemini Pro (High)": un renglón por nivel de esfuerzo, con el de fábrica primero.
fn parse_antigravity(said: &str) -> Vec<ModelInfo> {
    const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    let mut all: Vec<ModelInfo> = vec![];
    for (id, label) in said.lines().filter_map(|l| l.split_once('\t')).map(|(i, l)| (i.trim(), l.trim())) {
        let level = id.rsplit_once('-').filter(|(_, e)| LEVELS.contains(e) && label.ends_with(')'));
        let (base, name) = level.map_or((id, label), |(b, _)| (b, label.rsplit_once(" (").map_or(label, |l| l.0)));
        if !all.iter().any(|m| m.id == base) {
            all.push(ModelInfo {
                provider: ProviderId::Antigravity, id: base.into(), label: name.into(), tools: true, images: true, efforts: vec![],
                default_effort: level.map(|l| l.1.into()), ultracode: false, small: false,
            });
        }
        if let (Some(m), Some((_, e))) = (all.iter_mut().find(|m| m.id == base), level) {
            m.efforts.push(e.into());
            m.efforts.sort_by_key(|e| LEVELS.iter().position(|l| l == e));
        }
    }
    all
}

pub async fn ollama(env: &Env, engine: &Path, home: &Path, cwd: &Path) -> ProviderStatus {
    let id = ProviderId::Ollama;
    let mut cmd = tokio::process::Command::new(engine);
    let _ = std::fs::create_dir_all(home);
    cmd.env("CODEX_HOME", home);
    let mut ignored = None;
    let (models, skills, account) = tokio::join!(tokio::time::timeout(LIMIT, ollama_models(&env.ollama_url)), ask_codex(cmd, cwd, &mut ignored), crate::login::ollama_account(&env.ollama_url));
    let status = match models {
        Ok(Ok(models)) if models.is_empty() => missing(id, "Ollama no tiene modelos descargados"),
        Ok(Ok(models)) => available(id, models, skills.map(|s| s.1).unwrap_or_default()),
        _ => missing(id, "Ollama no está en ejecución"),
    };
    ProviderStatus { account, ..status }
}

/// Los modelos descargados, para saber si cambiaron. `None`: no está en ejecución.
pub async fn ollama_has(url: &str) -> Option<Vec<(String, String)>> {
    let http = reqwest::Client::builder().no_proxy().timeout(LIMIT).build().ok()?;
    let tags: Value = http.get(format!("{url}/api/tags")).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    let text = |m: &Value, k: &str| m[k].as_str().unwrap_or_default().to_string();
    let mut all: Vec<_> = tags["models"].as_array()?.iter().map(|m| (text(m, "name"), text(m, "digest"))).collect();
    all.sort();
    Some(all)
}

pub async fn ollama_has_tools(url: &str, model: &str) -> Result<bool> {
    let http = reqwest::Client::builder().no_proxy().build()?;
    let show = http.post(format!("{url}/api/show")).json(&json!({"model": model})).send().await.context("Ollama no está en ejecución")?;
    let show: Value = show.error_for_status().context("Ollama no tiene ese modelo")?.json().await?;
    Ok(show["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c == "tools")))
}

/// Descarga el modelo si no está. `true` si hizo falta.
pub async fn ollama_pull(url: &str, model: &str, mut progress: impl FnMut(String)) -> Result<bool> {
    let http = reqwest::Client::builder().no_proxy().build()?;
    let show = http.post(format!("{url}/api/show")).json(&json!({"model": model})).send().await.context("Ollama no está en ejecución")?;
    if show.status() != reqwest::StatusCode::NOT_FOUND {
        show.error_for_status()?;
        return Ok(false);
    }
    progress(format!("Descargando {model}…"));
    let mut res = http.post(format!("{url}/api/pull")).json(&json!({"model": model})).send().await?;
    let (mut buf, mut shown, mut finished) = (Vec::new(), String::new(), false);
    let mut parts: std::collections::HashMap<String, (u64, u64)> = Default::default();
    while let Some(chunk) = res.chunk().await? {
        buf.extend_from_slice(&chunk);
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let v: Value = serde_json::from_slice(&line).unwrap_or_default();
            if let Some(e) = v["error"].as_str() {
                return Err(anyhow!("No se pudo descargar {model}: {e}"));
            }
            finished |= v["status"] == "success";
            if let (Some(d), Some(total)) = (v["digest"].as_str(), v["total"].as_u64()) {
                parts.insert(d.into(), (v["completed"].as_u64().unwrap_or(0), total));
                let (have, all) = parts.values().fold((0, 0), |(a, b), (x, y)| (a + x, b + y));
                let gb = |n: u64| n as f64 / 1e9;
                let text = format!("Descargando {model}: {}% de {:.1} GB", have * 100 / all.max(1), gb(all));
                if text != shown {
                    progress(text.clone());
                    shown = text;
                }
            }
        }
    }
    if !finished {
        // Un error de una sola línea puede llegar sin salto al final.
        let v: Value = serde_json::from_slice(&buf).unwrap_or_default();
        if v["status"] != "success" {
            return Err(anyhow!("No se pudo descargar {model}: {}", v["error"].as_str().unwrap_or("la descarga se cortó")));
        }
    }
    Ok(true)
}

async fn ollama_models(url: &str) -> Result<Vec<ModelInfo>> {
    let http = reqwest::Client::builder().no_proxy().build()?;
    let tags: Value = http.get(format!("{url}/api/tags")).send().await?.error_for_status()?.json().await?;
    let mut models = vec![];
    for m in tags["models"].as_array().into_iter().flatten() {
        let Some(name) = m["name"].as_str() else { continue };
        let show: Value = http.post(format!("{url}/api/show")).json(&json!({"model": name})).send().await?.json().await?;
        let caps = show["capabilities"].as_array().cloned().unwrap_or_default();
        if !caps.iter().any(|c| c == "completion") {
            continue; // p. ej. modelos de embeddings
        }
        models.push(ModelInfo {
            provider: ProviderId::Ollama,
            id: name.into(),
            label: name.rsplit('/').next().unwrap_or(name).into(),
            tools: caps.iter().any(|c| c == "tools"),
            images: caps.iter().any(|c| c == "vision"),
            efforts: vec![],
            default_effort: None,
            ultracode: false,
            small: billions(&m["details"]["parameter_size"]).is_some_and(|b| b < SMALL),
        });
    }
    // Los chicos al final, para que no se elijan por estar primeros.
    models.sort_by_key(|m: &ModelInfo| m.small);
    Ok(models)
}

/// Miles de millones de parámetros por debajo de los que un modelo local no sigue bien una skill.
const SMALL: f64 = 8.0;

/// "4.0B" → 4.0, "770M" → 0.77.
fn billions(size: &Value) -> Option<f64> {
    let size = size.as_str()?;
    let (number, unit) = size.split_at(size.len().checked_sub(1)?);
    let number: f64 = number.parse().ok()?;
    match unit {
        "B" => Some(number),
        "M" => Some(number / 1000.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_model_of_antigravity_is_listed_once_with_its_levels() {
        let all = parse_antigravity("Aviso\ngemini-pro-high\tGemini Pro (High)\ngemini-pro-xhigh\tGemini Pro (XHigh)\ngemini-pro-low\tGemini Pro (Low)\nclaude-opus-thinking\tClaude Opus (Thinking)\n");
        let seen: Vec<_> = all.iter().map(|m| (m.id.as_str(), m.label.as_str(), m.efforts.join(" "), m.default_effort.as_deref())).collect();
        assert_eq!(seen, [("gemini-pro", "Gemini Pro", "low high xhigh".into(), Some("high")), ("claude-opus-thinking", "Claude Opus (Thinking)", String::new(), None)]);
    }
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    fn touch(path: PathBuf) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    fn env(home: &Path) -> Env {
        Env { home: home.into(), path: vec![], ollama_url: "http://127.0.0.1:1".into() }
    }

    #[test]
    fn finds_codex_inside_newest_extension() {
        let home = tempfile::tempdir().unwrap();
        for v in ["26.9.0", "26.12.0"] {
            touch(home.path().join(format!(".vscode/extensions/openai.chatgpt-{v}-x-y")).join(codex_bin()));
        }
        assert!(find_codex(&env(home.path())).is_some_and(|p| p.to_string_lossy().contains("26.12.0")));
        let found = env(home.path()).extensions("openai.chatgpt-");
        assert!(found[0].to_string_lossy().contains("26.12.0"), "{found:?}");
    }

    #[test]
    fn the_real_program_is_used_instead_of_the_npm_one() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("claude.cmd");
        touch(shim.clone());
        assert_eq!(native(&shim), None);
        let real = dir.path().join("node_modules/@anthropic-ai/claude-code/bin/claude.exe");
        touch(real.clone());
        assert_eq!(native(&shim), Some(real));
        assert_eq!(native(&dir.path().join("codex.cmd")), None);
    }

    /// Contesta cada conexión con la respuesta que toca, en orden.
    async fn server(answers: Vec<(&'static str, &'static str)>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = [0; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        url
    }

    #[tokio::test]
    async fn missing_local_model_is_downloaded() {
        let pull = "{\"status\":\"pulling manifest\"}\n{\"status\":\"p\",\"digest\":\"a\",\"total\":2000000000,\"completed\":1000000000}\n{\"status\":\"success\"}\n";
        let url = server(vec![("404 Not Found", "{}"), ("200 OK", pull)]).await;
        let mut seen = vec![];
        assert!(ollama_pull(&url, "a/b:9b", |s| seen.push(s)).await.unwrap());
        assert_eq!(seen, ["Descargando a/b:9b…", "Descargando a/b:9b: 50% de 2.0 GB"]);
        assert!(!ollama_pull(&server(vec![("200 OK", "{}")]).await, "a", |_| ()).await.unwrap());
        let url = server(vec![("404 Not Found", "{}"), ("200 OK", "{\"error\":\"file does not exist\"}")]).await;
        assert!(ollama_pull(&url, "a", |_| ()).await.unwrap_err().to_string().contains("file does not exist"));
    }

    #[tokio::test]
    async fn ollama_down_keeps_others() {
        let home = tempfile::tempdir().unwrap();
        touch(home.path().join("bin").join(crate::support::exe("claude")));
        let mut e = env(home.path());
        e.path = vec![home.path().join("bin")];
        let o = ollama(&e, Path::new("/no/existe"), home.path(), home.path()).await;
        assert!(!o.available);
        assert_eq!(o.reason.as_deref(), Some("Ollama no está en ejecución"));
        assert!(find_claude(&e).is_some());
    }

    #[tokio::test]
    async fn model_without_tools_is_chat_only() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = server.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let body = if String::from_utf8_lossy(&buf[..n]).starts_with("GET /api/tags") {
                    r#"{"models":[{"name":"dolphin3:latest"}]}"#
                } else {
                    r#"{"capabilities":["completion"]}"#
                };
                let r = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                s.write_all(r.as_bytes()).await.unwrap();
            }
        });
        let models = ollama_models(&url).await.unwrap();
        assert_eq!(models.len(), 1);
        assert!(!models[0].tools);
    }

    #[test]
    fn reads_model_size() {
        assert_eq!(billions(&json!("4.0B")), Some(4.0));
        assert_eq!(billions(&json!("770M")), Some(0.77));
        assert_eq!((billions(&json!("")), billions(&Value::Null)), (None, None));
    }

    #[test]
    fn newest_claude_wins() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("bin")).unwrap();
        let bin = crate::support::program(&home.path().join("bin"), "claude", "print('2.1.351 (Claude Code)')");
        let mut e = env(home.path());
        e.path = vec![home.path().join("bin")];
        touch(home.path().join(".vscode/extensions/anthropic.claude-code-2.1.99-darwin-arm64").join(CLAUDE_BIN));
        assert_eq!(find_claude(&e), Some(bin));
        touch(home.path().join(".rscode/extensions/anthropic.claude-code-2.1.358-darwin-arm64").join(CLAUDE_BIN));
        assert!(find_claude(&e).unwrap().to_string_lossy().contains("2.1.358"));
    }

    #[test]
    fn claude_models_come_from_the_program_with_version() {
        let r = json!({"models": [
            {"value": "default", "displayName": "Default", "resolvedModel": "claude-opus-5-5"},
            {"value": "fable", "displayName": "Fable", "resolvedModel": "claude-fable-5-2", "supportedEffortLevels": ["low", "xhigh"]},
        ], "commands": [{"name": "init", "description": "d", "argumentHint": ""}, {"name": "__interno"}]});
        let (models, commands) = parse_claude(&r);
        assert_eq!(models.len(), 1);
        assert_eq!((models[0].label.as_str(), models[0].ultracode, models[0].efforts.len()), ("Fable 5.2", true, 2));
        assert_eq!(commands.len(), 1);
    }
}
