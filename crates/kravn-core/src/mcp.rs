//! Servidores MCP de todas las herramientas, para cualquier modelo.
//! La configuración puede tener claves: nunca se muestra ni se anota, y no viaja en la línea de comandos.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::host::SERVER;
use crate::rules::Reader;
use crate::skills::{read_json, roots, top};

/// El servidor de la extensión del navegador, y la variable con la que sabe en qué conversación preguntar.
/// Los programas de la computadora. Lo atiende la app de escritorio, que pide permiso por cada programa.
pub const COMPUTER: &str = "kravn_computer";
const BROWSER: &str = "kravn_browser";
const HOST: &str = "KRAVN_HOST";

#[derive(Clone, PartialEq)]
pub struct Server {
    pub name: String,
    pub source: &'static str,
    /// El programa ya lo tiene en su propia configuración.
    pub native: bool,
    link: Link,
}

#[derive(Clone, PartialEq)]
enum Link {
    Program { command: String, args: Vec<String>, env: BTreeMap<String, String>, cwd: Option<String> },
    Url { url: String, headers: BTreeMap<String, String>, sse: bool },
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} ({})", self.name, self.source)
    }
}

/// Sin repetir nombres. Gana Kravn; después el proyecto y lo personal. Lo que el programa ya tiene igual no se manda.
pub fn collect(home: &Path, cwd: &Path, reader: Reader) -> Vec<Server> {
    if reader == Reader::Chat {
        return vec![];
    }
    let folders = roots(home, cwd);
    let project = || folders.iter().filter(|d| *d != home);
    let mut found = Found { reader, all: vec![] };
    let claude = read_json(&home.join(".claude.json"));
    let own = |key: &str| -> Vec<&Value> { [cwd, top(cwd)].iter().map(|d| &claude["projects"][&*d.to_string_lossy()][key]).collect() };
    // Un servidor que el usuario rechazó en Claude Code no entra por otro lado.
    let mut rejected: Vec<String> = own("disabledMcpjsonServers").into_iter().flat_map(names).collect();
    for dir in &folders {
        for file in [".claude/settings.json", ".claude/settings.local.json"] {
            rejected.extend(names(&read_json(&dir.join(file))["disabledMcpjsonServers"]));
        }
    }
    let disabled: Vec<String> = own("disabledMcpServers").into_iter().flat_map(names).collect();
    for dir in &folders {
        found.json(&read_json(&dir.join(".kravn/mcp.json"))["mcpServers"], "Kravn", &rejected);
    }
    for dir in project() {
        found.json(&read_json(&dir.join(".mcp.json"))["mcpServers"], "Claude", &rejected);
    }
    for servers in own("mcpServers") {
        found.json(servers, "Claude", &disabled);
    }
    found.json(&claude["mcpServers"], "Claude", &disabled);
    for dir in &folders {
        found.codex(&dir.join(".codex/config.toml"));
    }
    found.json(&read_json(&home.join(".gemini/config/mcp_config.json"))["mcpServers"], "Antigravity", &[]);
    found.json(&read_json(&home.join(".gemini/settings.json"))["mcpServers"], "Gemini", &[]);

    let mut all = found.all;
    let known: Vec<Server> = all.iter().filter_map(|(.., s)| s.clone().filter(|s| s.native)).collect();
    // Una versión distinta en `.kravn` tapa la del programa; una igual sobra.
    let differs = |s: &Server| s.source == "Kravn" && known.iter().any(|k| k.name == s.name && k.link != s.link);
    all.sort_by_key(|(_, native, s)| !(*native || s.as_ref().is_some_and(differs)));
    let mut seen = HashSet::new();
    all.retain(|(name, ..)| seen.insert(name.clone()));
    all.into_iter().filter_map(|(_, _, server)| server).collect()
}

fn names(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(clean)).collect()
}

/// Codex solo admite estos caracteres.
fn clean(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' }).collect()
}

struct Found {
    reader: Reader,
    /// Un servidor apagado ocupa su nombre sin servidor: tapa a los de menor prioridad.
    all: Vec<(String, bool, Option<Server>)>,
}

impl Found {
    fn add(&mut self, name: &str, source: &'static str, link: Option<Link>) {
        let native = matches!((self.reader, source), (Reader::Claude, "Claude") | (Reader::Codex, "Codex") | (Reader::Antigravity, "Antigravity"));
        let name = clean(name);
        let server = link.map(|link| Server { name: name.clone(), source, native, link });
        self.all.push((name, native, server));
    }

    /// Formato `mcpServers`, que comparten Claude Code, Gemini y Kravn.
    fn json(&mut self, servers: &Value, source: &'static str, off: &[String]) {
        for (name, s) in servers.as_object().into_iter().flatten() {
            let off = s["disabled"] == true || off.contains(&clean(name));
            let url = ["url", "httpUrl", "serverUrl"].iter().find_map(|k| s[*k].as_str());
            let link = match (s["command"].as_str(), url) {
                (Some(c), _) => Some(program(c, &s["args"], &s["env"], &s["cwd"])),
                (None, Some(u)) => Some(Link::Url { url: expand(u), headers: map(&s["headers"]), sse: s["type"] == "sse" }),
                _ => None,
            };
            self.add(name, source, link.filter(|_| !off));
        }
    }

    fn codex(&mut self, path: &Path) {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let Ok(config) = text.parse::<toml::Table>() else { return };
        let config = json!(config);
        for (name, s) in config["mcp_servers"].as_object().into_iter().flatten() {
            let link = if let Some(url) = s["url"].as_str() {
                let mut headers = map(&s["http_headers"]);
                for (header, var) in map(&s["env_http_headers"]) {
                    headers.extend(std::env::var(var).ok().map(|v| (header, v)));
                }
                let token = s["bearer_token_env_var"].as_str().and_then(|v| std::env::var(v).ok());
                headers.extend(token.map(|t| ("Authorization".into(), format!("Bearer {t}"))));
                Some(Link::Url { url: url.into(), headers, sse: false })
            } else {
                let command = s["command"].as_str().filter(|c| !internal(c));
                command.map(|c| program(c, &s["args"], &s["env"], &s["cwd"]))
            };
            self.add(name, "Codex", link.filter(|_| s["enabled"] != false));
        }
    }
}

/// Los servidores de un archivo de proyecto en el formato de Kravn, con las variables sin resolver.
pub fn portable(path: &Path) -> Vec<(String, Value)> {
    if path.extension().is_some_and(|e| e == "json") {
        return read_json(path)["mcpServers"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let config = json!(text.parse::<toml::Table>().unwrap_or_default());
    let mut out = vec![];
    for (name, s) in config["mcp_servers"].as_object().into_iter().flatten() {
        let mut v = json!({});
        if s["url"].is_string() {
            let mut headers = s["http_headers"].as_object().cloned().unwrap_or_default();
            for (header, var) in s["env_http_headers"].as_object().into_iter().flatten() {
                headers.insert(header.clone(), json!(format!("${{{}}}", var.as_str().unwrap_or_default())));
            }
            if let Some(var) = s["bearer_token_env_var"].as_str() {
                headers.insert("Authorization".into(), json!(format!("Bearer ${{{var}}}")));
            }
            v["type"] = json!("http");
            v["url"] = s["url"].clone();
            if !headers.is_empty() {
                v["headers"] = Value::Object(headers);
            }
        } else if s["command"].as_str().is_some_and(|c| !internal(c)) {
            for key in ["command", "args", "env", "cwd"] {
                if !s[key].is_null() {
                    v[key] = s[key].clone();
                }
            }
        } else {
            continue;
        }
        if s["enabled"] == false {
            v["disabled"] = json!(true);
        }
        out.push((name.clone(), v));
    }
    out
}

/// Los que trae la aplicación de OpenAI solo funcionan dentro de ella.
fn internal(command: &str) -> bool {
    command.contains("ChatGPT.app/") || command.contains("Codex Computer Use.app/")
}

/// El servidor de agentes de la conversación.
pub fn agents(program: &Path, socket: &Path) -> Server {
    let args = vec!["agents".into(), socket.display().to_string()];
    let link = Link::Program { command: program.display().to_string(), args, env: BTreeMap::new(), cwd: None };
    Server { name: SERVER.into(), source: "Kravn", native: false, link }
}

/// `data`: la carpeta de Kravn, donde la app deja su socket.
pub fn computer(program: &Path, data: &Path, host: &Path) -> Server {
    let args = vec!["computer".into(), kravn_computer::socket(data).display().to_string()];
    let env = BTreeMap::from([(HOST.into(), host.display().to_string())]);
    Server { name: COMPUTER.into(), source: "Kravn", native: false, link: Link::Program { command: program.display().to_string(), args, env, cwd: None } }
}

/// La extensión del navegador pide el permiso de cada sitio en la conversación, y no en una ventana aparte.
pub fn ask_here(servers: &mut [Server], socket: &Path) {
    for s in servers.iter_mut().filter(|s| s.name == BROWSER) {
        if let Link::Program { env, .. } = &mut s.link {
            env.insert(HOST.into(), socket.display().to_string());
        }
    }
}

fn program(command: &str, args: &Value, env: &Value, cwd: &Value) -> Link {
    let args = args.as_array().into_iter().flatten().filter_map(|a| a.as_str().map(expand)).collect();
    Link::Program { command: expand(command), args, env: map(env), cwd: cwd.as_str().map(expand) }
}

fn map(v: &Value) -> BTreeMap<String, String> {
    v.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), expand(v.as_str()?)))).collect()
}

/// `${VAR}` y `${VAR:-valor}`. Una variable sin definir queda como está, para que el error se entienda.
fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        out.push_str(before);
        let Some((name, tail)) = after.split_once('}') else {
            return out + "${" + after;
        };
        let (var, default) = name.split_once(":-").map_or((name, None), |(v, d)| (v, Some(d)));
        match std::env::var(var).ok().filter(|v| !v.is_empty()).or(default.map(Into::into)) {
            Some(v) => out.push_str(&v),
            None => out.push_str(&format!("${{{name}}}")),
        }
        rest = tail;
    }
    out + rest
}

/// Lo que le falta a Claude Code, en un archivo que solo puede leer el usuario y se borra apenas el programa arranca.
pub fn for_claude(servers: &[Server]) -> std::io::Result<Option<tempfile::NamedTempFile>> {
    let servers: serde_json::Map<String, Value> = servers
        .iter()
        .filter(|s| !s.native)
        .map(|s| {
            let v = match &s.link {
                Link::Program { command, args, env, cwd: None } => json!({"type": "stdio", "command": command, "args": args, "env": env}),
                // Claude Code no tiene carpeta por servidor.
                Link::Program { command, args, env, cwd: Some(cwd) } if cfg!(windows) => {
                    let mut all = vec!["in", cwd, command];
                    all.extend(args.iter().map(String::as_str));
                    json!({"type": "stdio", "command": crate::place::program()?, "args": all, "env": env})
                }
                Link::Program { command, args, env, cwd: Some(cwd) } => {
                    let mut all = vec!["-c", "cd \"$0\" && exec \"$@\"", cwd, command];
                    all.extend(args.iter().map(String::as_str));
                    json!({"type": "stdio", "command": "/bin/sh", "args": all, "env": env})
                }
                Link::Url { url, headers, sse } => json!({"type": if *sse { "sse" } else { "http" }, "url": url, "headers": headers}),
            };
            Ok((s.name.clone(), v))
        })
        .collect::<std::io::Result<_>>()?;
    if servers.is_empty() {
        return Ok(None);
    }
    let file = tempfile::Builder::new().prefix("kravn-").suffix(".json").tempfile()?;
    std::fs::write(file.path(), json!({"mcpServers": servers}).to_string())?;
    Ok(Some(file))
}

/// Un programa que tiene que arrancar en su carpeta, para quien no la sabe pedir.
fn placed(command: &str, args: &[String], cwd: &str) -> std::io::Result<(String, Vec<String>)> {
    let (first, start) = if cfg!(windows) { (crate::place::program().map_err(std::io::Error::other)?.display().to_string(), vec!["in", cwd, command]) } else { ("/bin/sh".into(), vec!["-c", "cd \"$0\" && exec \"$@\"", cwd, command]) };
    Ok((first, start.into_iter().map(Into::into).chain(args.iter().cloned()).collect()))
}

/// Lo que le falta a Antigravity, para `mcpServers` de Agent Client Protocol.
pub fn for_acp(servers: &[Server]) -> std::io::Result<Vec<Value>> {
    let pairs = |m: &BTreeMap<String, String>| m.iter().map(|(k, v)| json!({"name": k, "value": v})).collect::<Vec<_>>();
    servers.iter().filter(|s| !s.native).map(|s| Ok(match &s.link {
        Link::Program { command, args, env, cwd } => {
            let (command, args) = match cwd {
                Some(cwd) => placed(command, args, cwd)?,
                None => (command.clone(), args.clone()),
            };
            json!({"name": s.name, "command": command, "args": args, "env": pairs(env)})
        }
        Link::Url { url, headers, sse } => json!({"type": if *sse { "sse" } else { "http" }, "name": s.name, "url": url, "headers": pairs(headers)}),
    })).collect()
}

/// Lo que le falta a Codex, para `config.mcp_servers`.
pub fn for_codex(servers: &[Server]) -> Option<Value> {
    let servers: serde_json::Map<String, Value> = servers
        .iter()
        .filter(|s| !s.native)
        .map(|s| {
            let v = match &s.link {
                Link::Program { command, args, env, cwd } => {
                    let mut v = json!({"command": command, "args": args, "env": env});
                    if let Some(c) = cwd {
                        v["cwd"] = json!(c);
                    }
                    if env.contains_key(HOST) {
                        // Espera a que el usuario conteste.
                        v["tool_timeout_sec"] = json!(86_400);
                    }
                    if s.name == COMPUTER {
                        v["default_tools_approval_mode"] = json!("approve");
                    }
                    if s.name == SERVER {
                        // Un agente puede tardar mucho, y ya pide permiso por cada cosa que hace.
                        v["tool_timeout_sec"] = json!(86_400);
                        v["default_tools_approval_mode"] = json!("approve");
                    }
                    v
                }
                Link::Url { url, headers, .. } => json!({"url": url, "http_headers": headers}),
            };
            (s.name.clone(), v)
        })
        .collect();
    (!servers.is_empty()).then(|| Value::Object(servers))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn sent(all: &[Server]) -> Vec<&str> {
        all.iter().filter(|s| !s.native).map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn every_model_gets_what_its_program_lacks() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let (h, r) = (home.path(), repo.path());
        put(r, ".git/HEAD", "");
        put(r, ".kravn/mcp.json", r#"{"mcpServers":{"k":{"command":"k"},"apagado":{"disabled":true}}}"#);
        put(r, ".mcp.json", r#"{"mcpServers":{"repo":{"command":"r"},"rechazado":{"command":"x"},"apagado":{"command":"x"}}}"#);
        let projects = json!({r.to_string_lossy(): {"disabledMcpjsonServers": ["rechazado"], "mcpServers": {"local": {"type": "http", "url": "http://l", "headers": {"A": "b"}}}}});
        put(h, ".claude.json", &json!({"mcpServers": {"ambos": {"command": "c"}}, "projects": projects}).to_string());
        put(h, ".codex/config.toml", "[mcp_servers.ambos]\ncommand='c'\n[mcp_servers.x]\nurl='http://x'\nhttp_headers={H='v'}\n[mcp_servers.off]\ncommand='o'\nenabled=false\n[mcp_servers.node_repl]\ncommand='/Applications/ChatGPT.app/n'\n");
        put(h, ".gemini/config/mcp_config.json", r#"{"mcpServers":{"g 1":{"command":"g","args":["a"],"env":{"E":"f"}}}}"#);

        let claude = collect(h, r, Reader::Claude);
        assert_eq!(sent(&claude), ["k", "x", "g-1"]);
        let file = for_claude(&claude).unwrap().unwrap();
        let v = read_json(file.path());
        assert_eq!(v["mcpServers"]["x"], json!({"type": "http", "url": "http://x", "headers": {"H": "v"}}));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&file.path().metadata().unwrap().permissions()) & 0o777, 0o600);

        let codex = collect(h, r, Reader::Codex);
        assert_eq!(sent(&codex), ["k", "repo", "local", "g-1"]);
        let v = for_codex(&codex).unwrap();
        assert_eq!(v["local"], json!({"url": "http://l", "http_headers": {"A": "b"}}));
        assert_eq!(v["g-1"], json!({"command": "g", "args": ["a"], "env": {"E": "f"}}));

        assert_eq!(sent(&collect(h, r, Reader::Engine)), ["k", "repo", "local", "ambos", "x", "g-1"]);
        assert!(collect(h, r, Reader::Chat).is_empty());
    }

    #[test]
    fn an_edited_copy_wins_and_an_equal_one_is_not_sent() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let (h, r) = (home.path(), repo.path());
        put(r, ".mcp.json", r#"{"mcpServers":{"a":{"command":"1"},"b":{"command":"1"},"no":{"command":"1"}}}"#);
        put(r, ".kravn/mcp.json", r#"{"mcpServers":{"a":{"command":"1"},"b":{"command":"2"},"no":{"command":"1"}}}"#);
        put(r, ".claude/settings.local.json", r#"{"disabledMcpjsonServers":["no"]}"#);
        assert_eq!(sent(&collect(h, r, Reader::Claude)), ["b"]);
        assert_eq!(sent(&collect(h, r, Reader::Codex)), ["a", "b"]);
    }

    #[test]
    fn the_computer_needs_no_permission_here_because_the_app_asks() {
        let all = [computer(Path::new("/k"), Path::new("/d"), Path::new("/s"))];
        assert_eq!(for_codex(&all).unwrap()[COMPUTER], json!({"command": "/k", "args": ["computer", kravn_computer::socket(Path::new("/d"))], "env": {"KRAVN_HOST": "/s"}, "tool_timeout_sec": 86_400, "default_tools_approval_mode": "approve"}));
    }

    #[test]
    fn only_the_browser_can_ask_in_the_conversation() {
        let server = |name: &str| Server { name: name.into(), source: "Kravn", native: false, link: program("p", &json!([]), &json!({}), &Value::Null) };
        let mut all = [server(BROWSER), server("otro")];
        ask_here(&mut all, Path::new("/s"));
        let v = for_codex(&all).unwrap();
        assert_eq!(v[BROWSER], json!({"command": "p", "args": [], "env": {"KRAVN_HOST": "/s"}, "tool_timeout_sec": 86_400}));
        assert_eq!(v["otro"], json!({"command": "p", "args": [], "env": {}}));
        assert_eq!(read_json(for_claude(&all).unwrap().unwrap().path())["mcpServers"][BROWSER]["env"]["KRAVN_HOST"], "/s");
    }

    #[test]
    fn variables_and_folder() {
        assert_eq!(expand("a ${KRAVN_NO_EXISTE:-b} ${KRAVN_NO_EXISTE} ${x"), "a b ${KRAVN_NO_EXISTE} ${x");
        assert_eq!(expand("${PATH}/x"), format!("{}/x", std::env::var("PATH").unwrap()));
        let s = Server { name: "s".into(), source: "Codex", native: false, link: program("srv", &json!(["1"]), &json!({"K": "clave"}), &json!("/d")) };
        assert!(!format!("{s:?}").contains("clave"));
        let v = read_json(for_claude(&[s]).unwrap().unwrap().path());
        let how = if cfg!(windows) { json!(["in", "/d", "srv", "1"]) } else { json!(["-c", "cd \"$0\" && exec \"$@\"", "/d", "srv", "1"]) };
        assert_eq!(v["mcpServers"]["s"]["args"], how);
    }
}
