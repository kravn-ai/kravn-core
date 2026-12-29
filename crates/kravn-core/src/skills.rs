//! Skills y comandos de todas las herramientas, para usarlos con cualquier modelo.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use kravn_protocol::Command;

/// Carpetas de cada herramienta, relativas al inicio del usuario o al proyecto.
/// Las de Kravn van primero: valen aunque no haya ninguna otra herramienta instalada.
pub(crate) const SKILLS: &[(&str, &str)] = &[
    (".kravn/skills", "Kravn"),
    (".claude/skills", "Claude"),
    (".codex/skills", "Codex"),
    (".agents/skills", "Compartida"),
    (".gemini/config/skills", "Antigravity"),
    (".gemini/skills", "Gemini"),
    (".cursor/skills", "Cursor"),
    (".config/opencode/skills", "OpenCode"),
    (".opencode/skills", "OpenCode"),
];
pub(crate) const COMMANDS: &[(&str, &str)] = &[
    (".kravn/commands", "Kravn"),
    (".claude/commands", "Claude"),
    (".codex/prompts", "Codex"),
    (".cursor/commands", "Cursor"),
    (".config/opencode/commands", "OpenCode"),
    (".opencode/commands", "OpenCode"),
];

/// Comandos que trae Kravn, para que un proyecto se pueda preparar sin ninguna otra herramienta.
const BUILT_IN: &[(&str, &str)] = &[
    ("init.md", include_str!("../commands/init.md")),
    ("add-mcp.md", include_str!("../commands/add-mcp.md")),
    ("new-agent.md", include_str!("../commands/new-agent.md")),
    ("new-skill.md", include_str!("../commands/new-skill.md")),
    ("new-command.md", include_str!("../commands/new-command.md")),
    ("remember.md", include_str!("../commands/remember.md")),
];

/// Los deja como archivos porque los programas reciben los comandos por su ruta.
pub fn built_in(dir: &Path) -> Vec<Command> {
    let _ = std::fs::create_dir_all(dir);
    for (name, text) in BUILT_IN {
        let _ = std::fs::write(dir.join(name), text);
    }
    let mut found = vec![];
    commands_in(dir, "", "Kravn", &mut found);
    found
}

/// Skills que el modelo puede usar por su cuenta y su programa no conoce: las de Kravn y las del proyecto.
/// Las personales de otras herramientas quedan en el menú `/`: pueden ser cientos.
pub fn offered(home: &Path, cwd: &Path, native: &[&str]) -> Vec<Command> {
    let top = top(cwd);
    let mut found = scan(home, cwd);
    found.retain(|c| {
        let Some(path) = c.path.as_deref().map(Path::new) else { return false };
        let near = c.source == "Kravn" || (top != home && path.starts_with(top));
        near && path.ends_with("SKILL.md") && !native.contains(&c.source.as_str()) && {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let known = crate::import::originals(path).iter().any(|(s, p)| native.contains(s) && std::fs::read_to_string(p).is_ok_and(|t| t == text));
            !known && field(split(&text).0, "disable-model-invocation").as_deref() != Some("true")
        }
    });
    found
}

/// Lo que hay en disco. El proyecto gana sobre lo personal cuando el nombre se repite.
pub fn scan(home: &Path, cwd: &Path) -> Vec<Command> {
    let mut found = vec![];
    for root in roots(home, cwd) {
        for (dir, source) in SKILLS {
            skills_in(&root.join(dir), "", source, &mut found);
        }
        for (dir, source) in COMMANDS {
            commands_in(&root.join(dir), "", source, &mut found);
        }
    }
    for plugin in subdirs(&home.join(".gemini/config/plugins")) {
        skills_in(&plugin.join("skills"), &format!("{}:", name_of(&plugin)), "Antigravity", &mut found);
    }
    let mut seen = HashSet::new();
    found.retain(|c| seen.insert(c.name.clone()));
    // Una copia editada en `.kravn` vale más que el original que conoce cada programa.
    for c in found.iter_mut().filter(|c| c.source == "Kravn") {
        let Some(path) = c.path.as_deref().map(Path::new) else { continue };
        let own = std::fs::read(path).ok();
        c.inject = crate::import::originals(path).iter().any(|(_, p)| std::fs::read(p).ok() != own);
    }
    found
}

/// Archivo de cada comando de Claude Code: el programa informa los nombres pero no dónde están.
/// Incluye los plugins, que `scan` omite porque solo el programa sabe cuáles están activos.
pub fn claude_paths(home: &Path, cwd: &Path) -> HashMap<String, String> {
    let mut found = vec![];
    for root in roots(home, cwd) {
        skills_in(&root.join(".claude/skills"), "", "Claude", &mut found);
        commands_in(&root.join(".claude/commands"), "", "Claude", &mut found);
    }
    for account in subdirs(&home.join(".claude/skills/synced")) {
        skills_in(&account, "", "Claude", &mut found);
    }
    for plugin in claude_plugins(home) {
        let manifest = read_json(&plugin.join(".claude-plugin/plugin.json"));
        let prefix = format!("{}:", manifest["name"].as_str().unwrap_or(&name_of(&plugin)));
        for (key, folder) in [("skills", "skills"), ("commands", "commands")] {
            let mut dirs = vec![plugin.join(folder)];
            let extra = &manifest[key];
            let extra = extra.as_str().into_iter().chain(extra.as_array().into_iter().flatten().filter_map(|v| v.as_str()));
            dirs.extend(extra.map(|d| plugin.join(d.trim_start_matches("./"))));
            for dir in dirs {
                if key == "skills" { skills_in(&dir, &prefix, "Claude", &mut found) } else { commands_in(&dir, &prefix, "Claude", &mut found) }
            }
        }
    }
    let mut paths = HashMap::new();
    for c in found {
        if let Some(p) = c.path {
            paths.entry(c.name).or_insert(p);
        }
    }
    paths
}

/// Raíz del repositorio o, si no hay, la carpeta abierta.
pub(crate) fn top(cwd: &Path) -> &Path {
    cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(cwd)
}

/// Desde la carpeta abierta hacia arriba hasta la raíz del repositorio, y al final el inicio del usuario.
pub(crate) fn roots(home: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = vec![];
    let top = top(cwd);
    for dir in cwd.ancestors().take_while(|d| d.starts_with(top)) {
        all.push(dir.into());
    }
    all.retain(|d| d != home);
    all.push(home.into());
    all
}

fn claude_plugins(home: &Path) -> Vec<PathBuf> {
    let base = home.join(".claude/plugins");
    let installed = read_json(&base.join("installed_plugins.json"));
    let mut all: Vec<PathBuf> = installed["plugins"]
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .flat_map(|v| v.as_array().into_iter().flatten())
        .filter_map(|v| v["installPath"].as_str().map(PathBuf::from))
        .collect();
    all.extend(subdirs(&base.join("synced")).iter().flat_map(|d| subdirs(d)));
    all
}

/// La carpeta de un complemento de Claude Code, por su nombre.
pub(crate) fn plugin(home: &Path, name: &str) -> Option<PathBuf> {
    claude_plugins(home).into_iter().find(|p| plugin_name(p) == name)
}

pub(crate) fn plugins_with_agents(home: &Path) -> bool {
    claude_plugins(home).iter().any(|p| !entries(&p.join("agents")).is_empty())
}

fn plugin_name(plugin: &Path) -> String {
    read_json(&plugin.join(".claude-plugin/plugin.json"))["name"].as_str().map_or_else(|| name_of(plugin), Into::into)
}

pub(crate) fn read_json(path: &Path) -> serde_json::Value {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Entradas en orden alfabético; una carpeta inexistente no tiene ninguna.
pub(crate) fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    all
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    entries(dir).into_iter().filter(|p| p.is_dir()).collect()
}

fn skills_in(dir: &Path, prefix: &str, source: &str, out: &mut Vec<Command>) {
    for skill in subdirs(dir) {
        out.extend(read(&skill.join("SKILL.md"), format!("{prefix}{}", name_of(&skill)), source));
    }
}

/// Los comandos en subcarpetas se llaman `carpeta:comando`.
fn commands_in(dir: &Path, prefix: &str, source: &str, out: &mut Vec<Command>) {
    for path in entries(dir) {
        if path.is_dir() {
            // Un enlace a una carpeta superior haría la búsqueda infinita.
            if !path.is_symlink() {
                commands_in(&path, &format!("{prefix}{}:", name_of(&path)), source, out);
            }
        } else if path.extension().is_some_and(|e| e == "md") {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            out.extend(read(&path, format!("{prefix}{name}"), source));
        }
    }
}

fn read(path: &Path, name: String, source: &str) -> Option<Command> {
    let text = std::fs::read_to_string(path).ok()?;
    let (head, _) = split(&text);
    if field(head, "user-invocable").as_deref() == Some("false") {
        return None;
    }
    Some(Command {
        name,
        description: field(head, "description").unwrap_or_default(),
        hint: field(head, "argument-hint").unwrap_or_default(),
        path: Some(path.to_string_lossy().into_owned()),
        source: source.into(),
        inject: false,
        workflow: needs_workflow(path),
    })
}

/// Ninguna skill declara que usa la herramienta Workflow: se busca en sus instrucciones, que pueden estar
/// repartidas en varios archivos. Un modelo sin herramientas no la puede usar.
pub fn needs_workflow(path: &Path) -> bool {
    fn any(dir: &Path, depth: u8) -> bool {
        entries(dir).iter().any(|p| match p.is_dir() {
            true => depth > 0 && !p.is_symlink() && any(p, depth - 1),
            false => p.extension().is_some_and(|e| e == "md") && says(p),
        })
    }
    fn says(p: &Path) -> bool {
        std::fs::read_to_string(p).is_ok_and(|t| t.contains("Workflow tool"))
    }
    says(path) || (path.ends_with("SKILL.md") && path.parent().is_some_and(|d| any(d, 2)))
}

/// Encabezado entre `---` y cuerpo.
pub(crate) fn split(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text.strip_prefix("---").and_then(|t| t.find('\n').map(|i| &t[i + 1..])) else { return ("", text) };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (&rest[..at], &rest[at + line.len()..]);
        }
        at += line.len();
    }
    ("", text)
}

/// Un campo de texto del encabezado, también si ocupa varias líneas.
pub(crate) fn field(head: &str, key: &str) -> Option<String> {
    let mut lines = head.lines();
    let first = lines.find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?.trim();
    let mut parts = vec![];
    if !(first.starts_with('>') || first.starts_with('|')) {
        parts.push(first);
    }
    parts.extend(lines.take_while(|l| l.is_empty() || l.starts_with([' ', '\t'])).map(str::trim).filter(|l| !l.is_empty()));
    let value = parts.join(" ");
    let quoted = ['"', '\''].iter().find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q));
    Some(quoted.unwrap_or(&value).to_string())
}

/// Mensaje con las instrucciones completas, para un programa que no conoce esta skill.
/// `claude`: lo va a leer Claude Code, que sí tiene lo que nombran las instrucciones.
pub fn expand(command: &Command, text: &str, claude: bool) -> Result<String> {
    let path = Path::new(command.path.as_deref().context("El comando no tiene archivo")?);
    let file = std::fs::read_to_string(path).with_context(|| format!("No se pudo leer /{}", command.name))?;
    let dir = path.parent().unwrap_or(path);
    let plugin = dir.ancestors().find(|d| d.join(".claude-plugin").is_dir()).unwrap_or(dir);
    let args = text.trim_start().strip_prefix('/').and_then(|t| t.strip_prefix(command.name.as_str())).unwrap_or(text).trim();
    let body = split(&file).1.trim();
    let takes_args = body.contains("$ARGUMENTS");
    let body = body
        .replace("${CLAUDE_SKILL_DIR}", &dir.to_string_lossy())
        .replace("${CLAUDE_PLUGIN_ROOT}", &plugin.to_string_lossy())
        .replace("$ARGUMENTS", args);
    let mut out = format!(
        "El usuario invocó `/{}`. Seguí estas instrucciones. Si nombran una herramienta que no tenés, usá la tuya equivalente. \
         Las rutas relativas parten de {}\n\n<instrucciones>\n{body}\n</instrucciones>",
        command.name,
        dir.display(),
    );
    if !claude {
        out.push_str("\n\nEstás en Kravn, no en Claude Code: no recomiendes ajustes ni comandos de Claude Code, aunque lo digan las instrucciones. \
                      Si falta una herramienta que no podés reemplazar, decí qué quedó sin hacer.\n\
                      Las herramientas que nombran las instrucciones están en el servidor MCP `kravn_agents`, con el mismo uso:\n\
                      - `Workflow` existe, y es la de ese servidor. Tiene `name`, `script` y `args`. La respuesta de la llamada ya es el resultado final, con la ruta del archivo de salida: \
                      no hay un aviso aparte, así que salteá los pasos para esperar, como `keep-waiting.sh`. No tiene `resumeFromRunId`.\n\
                      - `Agent` o `Task` es `run_agent`: el tipo de agente va en `agent` (también `complemento:agente`) y el pedido en `task`.\n\
                      - `AskUserQuestion` y `TodoWrite` se llaman igual.\n\
                      - Leer, buscar y escribir archivos se hace con la terminal.");
    }
    if !takes_args && !args.is_empty() {
        out.push_str(&format!("\n\nEl usuario escribió esto junto a `/{}`. Es el pedido o el texto sobre el que tenés que trabajar ahora, siguiendo las instrucciones:\n\n{args}", command.name));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn names(all: &[Command]) -> Vec<(&str, &str)> {
        all.iter().map(|c| (c.name.as_str(), c.source.as_str())).collect()
    }

    #[test]
    fn collects_every_tool_and_project_wins() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        put(home.path(), ".claude/skills/slop/SKILL.md", "---\nname: slop\ndescription: personal\n---\nx");
        put(home.path(), ".codex/prompts/revisar.md", "sin encabezado");
        put(home.path(), ".gemini/config/skills/agy/SKILL.md", "---\ndescription: a\n---\n");
        put(home.path(), ".claude/skills/interna/SKILL.md", "---\nuser-invocable: false\n---\n");
        put(repo.path(), ".git/HEAD", "");
        put(repo.path(), ".claude/skills/slop/SKILL.md", "---\ndescription: proyecto\n---\n");
        put(repo.path(), ".claude/commands/db/migrar.md", "m");
        std::fs::create_dir_all(repo.path().join("app")).unwrap();
        let all = scan(home.path(), &repo.path().join("app"));
        assert_eq!(names(&all), [("slop", "Claude"), ("db:migrar", "Claude"), ("agy", "Antigravity"), ("revisar", "Codex")]);
        assert_eq!(all[0].description, "proyecto");
    }

    #[test]
    fn a_project_with_only_kravn_has_skills_and_commands() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        put(repo.path(), ".kravn/skills/nota/SKILL.md", "---\ndescription: d\n---\nx");
        put(repo.path(), ".kravn/skills/manual/SKILL.md", "---\ndisable-model-invocation: true\n---\nx");
        put(repo.path(), ".kravn/commands/ver.md", "x");
        put(repo.path(), ".claude/skills/nota/SKILL.md", "otra");
        put(repo.path(), ".claude/skills/c/SKILL.md", "x");
        put(home.path(), ".claude/skills/personal/SKILL.md", "x");
        let all = scan(home.path(), repo.path());
        assert_eq!(names(&all), [("manual", "Kravn"), ("nota", "Kravn"), ("c", "Claude"), ("ver", "Kravn"), ("personal", "Claude")]);
        assert_eq!(names(&offered(home.path(), repo.path(), &[])), [("nota", "Kravn"), ("c", "Claude")]);
        assert_eq!(names(&offered(home.path(), repo.path(), &["Claude"])), [("nota", "Kravn")]);
        let own = built_in(&home.path().join("data"));
        assert_eq!(own.len(), BUILT_IN.len());
        assert!(own.iter().all(|c| !c.description.is_empty()));
    }

    #[test]
    fn knows_which_ones_need_claude() {
        let home = tempfile::tempdir().unwrap();
        put(home.path(), ".claude/skills/scan/SKILL.md", "Elegí un trabajo de jobs/");
        put(home.path(), ".claude/skills/scan/jobs/a.md", "If the Workflow tool is missing, stop");
        put(home.path(), ".claude/skills/cloud/SKILL.md", "Use `Workflow` classes and Workflows");
        put(home.path(), ".claude/commands/solo.md", "Call the Workflow tool");
        put(home.path(), ".claude/commands/otro.md", "nada");
        let all = scan(home.path(), home.path());
        let mut found: Vec<&str> = all.iter().filter(|c| c.workflow).map(|c| c.name.as_str()).collect();
        found.sort();
        assert_eq!(found, ["scan", "solo"]);
        let scan = all.iter().find(|c| c.name == "scan").unwrap();
        assert!(expand(scan, "/scan", false).unwrap().contains("no recomiendes ajustes"));
        assert!(!expand(scan, "/scan", true).unwrap().contains("no recomiendes ajustes"));
    }

    #[test]
    fn claude_plugins_use_their_prefix_and_stay_out_of_the_scan() {
        let home = tempfile::tempdir().unwrap();
        let p = home.path().join("p");
        put(&p, ".claude-plugin/plugin.json", r#"{"name":"super"}"#);
        put(&p, "skills/plan/SKILL.md", "x");
        put(&p, "commands/ir.md", "x");
        put(home.path(), ".claude/plugins/installed_plugins.json", &serde_json::json!({"plugins": {"a@b": [{"installPath": p}]}}).to_string());
        let paths = claude_paths(home.path(), home.path());
        assert!(paths.contains_key("super:plan") && paths.contains_key("super:ir"), "{paths:?}");
        assert!(scan(home.path(), home.path()).is_empty());
    }

    #[test]
    fn reads_folded_and_quoted_fields() {
        let head = "description: >\n  una\n  dos\nargument-hint: \"[a: b]\"\n";
        assert_eq!(field(head, "description").unwrap(), "una dos");
        assert_eq!(field(head, "argument-hint").unwrap(), "[a: b]");
        assert_eq!(field(head, "name"), None);
    }

    #[test]
    fn expands_with_folder_and_arguments() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "SKILL.md", "---\nname: s\n---\nHacé esto con ${CLAUDE_SKILL_DIR}/a.md");
        put(dir.path(), "c.md", "Revisá $ARGUMENTS ya");
        let c = |f: &str| Command {
            name: "s".into(), description: String::new(), hint: String::new(), source: String::new(), inject: true, workflow: false,
            path: Some(dir.path().join(f).display().to_string()),
        };
        let out = expand(&c("SKILL.md"), "/s mi texto\ncon ñ", true).unwrap();
        assert!(out.contains(&format!("Hacé esto con {}/a.md", dir.path().display())) && !out.contains("name: s"), "{out}");
        assert!(out.ends_with("siguiendo las instrucciones:\n\nmi texto\ncon ñ"), "{out}");
        let out = expand(&c("c.md"), "/s @lib.rs", true).unwrap();
        assert!(out.contains("Revisá @lib.rs ya") && !out.contains("junto a `/s`"), "{out}");
        assert!(expand(&c("no.md"), "/s", true).is_err());
    }
}
