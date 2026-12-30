//! Copia a `.kravn/` lo que el proyecto ya tiene de otras herramientas, en el formato de Kravn.
//!
//! Los originales no se tocan. Una copia sin editar sigue los cambios del original; una editada o borrada
//! por el usuario queda como está. Lo personal (`~/.claude` y demás) no se copia: se lee en su lugar.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use serde_json::json;

use crate::os::slashes;
use crate::skills::{entries, read_json, roots, COMMANDS, SKILLS};
use crate::{agents, mcp, memory};

const RECORD: &str = "imported.json";
const MAX_FILES: usize = 3000;
const MAX_SIZE: u64 = 5_000_000;

/// Devuelve lo que copió o actualizó, con ruta relativa a `.kravn/`.
pub fn run(home: &Path, cwd: &Path) -> Vec<String> {
    let mut changed = vec![];
    for root in roots(home, cwd).iter().filter(|r| *r != home && r.parent().is_some()) {
        // Un proyecto que no se puede copiar (disco de solo lectura) igual se puede usar.
        let _ = project(root, &mut changed);
    }
    changed
}

/// Algo que se copia o se descarta entero: una skill con sus archivos, un agente, un comando.
struct Unit {
    from: PathBuf,
    /// Destino dentro de `.kravn/`.
    to: String,
    convert: Convert,
}

#[derive(Clone, Copy, PartialEq)]
enum Convert {
    None,
    Agent,
    CodexAgent,
}

fn project(root: &Path, changed: &mut Vec<String>) -> Result<()> {
    let mut units: Vec<Unit> = vec![];
    let mut add = |from: PathBuf, to: String, convert| {
        // Dos herramientas con lo mismo: queda la primera.
        if !units.iter().any(|u: &Unit| u.to == to) {
            units.push(Unit { from, to, convert });
        }
    };
    let own = |dir: &str| dir.starts_with(".kravn/");
    for (dir, _) in SKILLS.iter().filter(|(d, _)| !own(d)) {
        for skill in entries(&root.join(dir)).into_iter().filter(|p| p.join("SKILL.md").is_file()) {
            add(skill.clone(), format!("skills/{}", name(&skill)), Convert::None);
        }
    }
    let commands = COMMANDS.iter().filter(|(d, _)| !own(d)).map(|(d, _)| (*d, "commands", "md", Convert::None));
    let rest = [(".claude/agents", "agents", "md", Convert::Agent), (".codex/agents", "agents", "toml", Convert::CodexAgent), (".claude/rules", "rules", "md", Convert::None)];
    for (dir, to, extension, convert) in commands.chain(rest) {
        let base = root.join(dir);
        let mut found = vec![];
        files(&base, &mut found);
        for file in found.into_iter().filter(|f| f.extension().is_some_and(|e| e == extension)) {
            let rel = file.strip_prefix(&base)?.with_extension("md");
            add(file.clone(), format!("{to}/{}", slashes(&rel)), convert);
        }
    }
    let servers: Vec<PathBuf> = [".mcp.json", ".codex/config.toml"].iter().map(|f| root.join(f)).filter(|f| f.is_file()).collect();
    if units.is_empty() && servers.is_empty() {
        return Ok(());
    }

    let kravn = root.join(".kravn");
    let ignored = ignored(root, units.iter().map(|u| &u.from).chain(&servers));
    let record_path = kravn.join(RECORD);
    let mut record: BTreeMap<String, String> = std::fs::read(&record_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let before = record.clone();
    let inside = root.canonicalize()?;
    for unit in units {
        let mut found = vec![];
        if unit.from.is_dir() { files(&unit.from, &mut found) } else { found.push(unit.from.clone()) }
        let mut wrote = false;
        for file in found.into_iter().take(MAX_FILES) {
            // Un enlace hacia afuera podría meter en el repositorio un archivo privado.
            let safe = file.canonicalize().is_ok_and(|p| p.starts_with(&inside)) && file.metadata().is_ok_and(|m| m.len() <= MAX_SIZE);
            if !safe {
                continue;
            }
            let to = if unit.from.is_dir() { format!("{}/{}", unit.to, slashes(file.strip_prefix(&unit.from)?)) } else { unit.to.clone() };
            let Ok(original) = std::fs::read(&file) else { continue };
            let content = match unit.convert {
                Convert::None => original,
                Convert::Agent => agents::from_claude(&String::from_utf8_lossy(&original)).into_bytes(),
                Convert::CodexAgent => match agents::from_codex(&String::from_utf8_lossy(&original)) {
                    Some(text) => text.into_bytes(),
                    None => continue,
                },
            };
            let target = kravn.join(&to);
            let current = std::fs::read(&target).ok();
            let key = slashes(file.strip_prefix(root)?);
            if update(&mut record, key, hash(&content), current.as_deref().map(hash)) {
                if !wrote {
                    memory::write_ignore(root)?;
                    if ignored.contains(&unit.from) {
                        ignore(&kravn, &unit.to)?;
                    }
                }
                wrote = true;
                std::fs::create_dir_all(target.parent().context("sin carpeta")?)?;
                // `copy` conserva el permiso de ejecución de los guiones.
                if unit.convert == Convert::None { std::fs::copy(&file, &target).map(drop)? } else { std::fs::write(&target, content)? }
            }
        }
        if wrote {
            changed.push(unit.to);
        }
    }

    let path = kravn.join("mcp.json");
    let mut own = read_json(&path);
    // Un archivo con un error de sintaxis se deja como está.
    if !path.exists() || own.is_object() {
        let mut wrote = false;
        // Una configuración que git ignora puede tener claves: se sigue leyendo en su lugar.
        for file in servers.iter().filter(|f| !ignored.contains(f)) {
            for (name, server) in mcp::portable(file) {
                let key = format!("{}#{name}", slashes(file.strip_prefix(root)?));
                let current = own["mcpServers"].get(&name).map(|v| hash(v.to_string().as_bytes()));
                if update(&mut record, key, hash(server.to_string().as_bytes()), current) {
                    if !own.is_object() {
                        own = json!({});
                    }
                    if !own["mcpServers"].is_object() {
                        own["mcpServers"] = json!({});
                    }
                    own["mcpServers"][&name] = server;
                    changed.push(format!("mcp.json: {name}"));
                    wrote = true;
                }
            }
        }
        if wrote {
            memory::write_ignore(root)?;
            std::fs::write(&path, serde_json::to_string_pretty(&own)? + "\n")?;
        }
    }
    if record != before {
        std::fs::create_dir_all(&kravn)?;
        std::fs::write(&record_path, serde_json::to_string_pretty(&record)? + "\n")?;
    }
    Ok(())
}

/// Decide si hay que escribir la copia y anota la versión del original que ya se tuvo en cuenta.
fn update(record: &mut BTreeMap<String, String>, key: String, new: String, current: Option<String>) -> bool {
    let known = record.insert(key, new.clone());
    match (known, current) {
        (Some(k), _) if k == new => false,
        (None, None) => true,
        // El original cambió: se actualiza solo si la copia sigue como la dejó Kravn.
        (Some(k), Some(c)) => c == k && c != new,
        // Borrada por el usuario, o ya había algo propio con ese nombre.
        (Some(_), None) | (None, Some(_)) => false,
    }
}

/// FNV-1a: tiene que dar lo mismo en cualquier máquina y versión, porque el registro viaja con el proyecto.
pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:016x}", bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3)))
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for path in entries(dir) {
        if out.len() >= MAX_FILES || matches!(name(&path).as_str(), "node_modules" | ".git" | ".DS_Store") {
            continue;
        }
        if path.is_dir() {
            // Un enlace a una carpeta superior haría la búsqueda infinita.
            if !path.is_symlink() {
                files(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// Lo que git ignora hoy, para que la copia tampoco se publique.
fn ignored<'a>(root: &Path, paths: impl Iterator<Item = &'a PathBuf>) -> Vec<PathBuf> {
    let paths: Vec<&PathBuf> = paths.collect();
    let run = || -> Result<String> {
        let mut git = Command::new("git").arg("-C").arg(root).args(["check-ignore", "-z", "--stdin"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let input: String = paths.iter().map(|p| format!("{}\0", p.display())).collect();
        let mut stdin = git.stdin.take().context("sin stdin")?;
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let out = git.wait_with_output()?;
        let _ = writer.join();
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    run().unwrap_or_default().split('\0').filter(|p| !p.is_empty()).map(PathBuf::from).collect()
}

fn ignore(kravn: &Path, path: &str) -> Result<()> {
    let file = kravn.join(".gitignore");
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    let line = format!("/{path}");
    if !text.lines().any(|l| l == line) {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        std::fs::write(&file, format!("{text}{line}\n"))?;
    }
    Ok(())
}

/// Versión de otra herramienta, en el mismo proyecto, de una skill o comando de `.kravn/`.
pub fn originals(path: &Path) -> Vec<(&'static str, PathBuf)> {
    let Some(kravn) = path.ancestors().find(|d| d.file_name().is_some_and(|n| n == ".kravn")) else { return vec![] };
    let (Some(root), Ok(rel)) = (kravn.parent(), path.strip_prefix(kravn)) else { return vec![] };
    let mut parts = rel.components();
    let table = match parts.next().and_then(|c| c.as_os_str().to_str()) {
        Some("skills") => SKILLS,
        Some("commands") => COMMANDS,
        _ => return vec![],
    };
    table.iter().filter(|(d, _)| !d.starts_with(".kravn/")).map(|(d, source)| (*source, root.join(d).join(parts.as_path()))).filter(|(_, p)| p.is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn get(root: &Path, path: &str) -> Option<String> {
        std::fs::read_to_string(root.join(path)).ok()
    }

    #[test]
    fn copies_every_tool_and_converts_models() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        put(home.path(), ".claude/agents/personal.md", "---\nname: p\n---\nx");
        put(r, ".git/HEAD", "");
        put(r, ".claude/agents/a.md", "---\nname: a\ndescription: d\nmodel: sonnet\n---\nmodel: sonnet");
        put(r, ".codex/agents/a.toml", "name='a'\ndescription='otra'\ndeveloper_instructions='x'");
        put(r, ".codex/agents/b.toml", "name='b'\ndescription='de codex'\nmodel='gpt-6.1-terra'\ndeveloper_instructions='''\nhacé b\n'''");
        put(r, ".claude/skills/s/SKILL.md", "s");
        put(r, ".claude/skills/s/scripts/x.sh", "echo");
        put(r, ".claude/commands/db/ver.md", "c");
        put(r, ".claude/rules/r.md", "r");
        put(r, ".claude/settings.local.json", "{}");
        put(r, ".mcp.json", r#"{"mcpServers":{"m":{"command":"m","env":{"K":"${K}"}}}}"#);
        put(r, ".codex/config.toml", "[mcp_servers.x]\nurl='http://x'\nbearer_token_env_var='T'\n");
        let changed = run(home.path(), r);
        assert_eq!(changed, ["skills/s", "commands/db/ver.md", "agents/a.md", "agents/b.md", "rules/r.md", "mcp.json: m", "mcp.json: x"]);
        assert_eq!(get(r, ".kravn/agents/a.md").unwrap(), "---\nname: a\ndescription: d\nmodel: claude/sonnet\n---\nmodel: sonnet");
        let b = get(r, ".kravn/agents/b.md").unwrap();
        assert!(b.contains("model: openai/gpt-6.1-terra") && b.ends_with("---\nhacé b\n"), "{b}");
        assert_eq!(get(r, ".kravn/skills/s/scripts/x.sh").unwrap(), "echo");
        let m = read_json(&r.join(".kravn/mcp.json"));
        assert_eq!(m["mcpServers"]["m"]["env"]["K"], "${K}");
        assert_eq!(m["mcpServers"]["x"], json!({"type": "http", "url": "http://x", "headers": {"Authorization": "Bearer ${T}"}}));
        assert!(!r.join(".kravn/settings.local.json").exists() && !r.join(".kravn/agents/personal.md").exists());
        assert!(run(home.path(), r).is_empty());
    }

    #[test]
    fn follows_the_original_until_the_user_edits_the_copy() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        for f in ["a", "b", "c"] {
            put(r, &format!(".claude/rules/{f}.md"), "uno");
        }
        put(r, ".kravn/rules/c.md", "mía");
        put(r, ".mcp.json", r#"{"mcpServers":{"m":{"command":"1"}}}"#);
        run(home.path(), r);
        assert_eq!(get(r, ".kravn/rules/c.md").unwrap(), "mía");
        put(r, ".kravn/rules/a.md", "editada");
        for f in ["a", "b", "c"] {
            put(r, &format!(".claude/rules/{f}.md"), "dos");
        }
        put(r, ".mcp.json", r#"{"mcpServers":{"m":{"command":"2"}}}"#);
        assert_eq!(run(home.path(), r), ["rules/b.md", "mcp.json: m"]);
        assert_eq!((get(r, ".kravn/rules/a.md").unwrap(), get(r, ".kravn/rules/b.md").unwrap()), ("editada".into(), "dos".into()));
        // Lo borrado no vuelve.
        std::fs::remove_file(r.join(".kravn/rules/b.md")).unwrap();
        put(r, ".claude/rules/b.md", "tres");
        assert!(run(home.path(), r).is_empty() && run(home.path(), r).is_empty());
        put(r, ".kravn/mcp.json", "{roto");
        put(r, ".mcp.json", r#"{"mcpServers":{"n":{"command":"2"}}}"#);
        run(home.path(), r);
        assert_eq!(get(r, ".kravn/mcp.json").unwrap(), "{roto");
    }

    #[test]
    fn what_git_ignores_and_links_to_outside_stay_private() {
        let home = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        let r = &crate::os::real(base.path()).unwrap().join("repo");
        put(base.path(), "clave", "SECRETO");
        put(r, ".gitignore", ".codex/\n.claude/skills/privada/\n");
        put(r, ".claude/skills/privada/SKILL.md", "p");
        put(r, ".claude/skills/s/SKILL.md", "s");
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.path().join("clave"), r.join(".claude/skills/s/clave")).unwrap();
        put(r, ".codex/config.toml", "[mcp_servers.x]\ncommand='x'\nenv={K='SECRETO'}\n");
        let git = |args: &[&str]| Command::new("git").arg("-C").arg(r).args(args).output().unwrap();
        git(&["init", "-q"]);
        run(home.path(), r);
        assert!(r.join(".kravn/skills/privada/SKILL.md").exists());
        let seen = String::from_utf8(git(&["ls-files", "-o", "--exclude-standard", ".kravn"]).stdout).unwrap();
        assert_eq!(seen, ".kravn/.gitignore\n.kravn/imported.json\n.kravn/skills/s/SKILL.md\n");
        assert!(get(r, ".kravn/.gitignore").unwrap().contains("/memory/journal/"));
    }
}
