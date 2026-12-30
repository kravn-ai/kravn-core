//! Memoria del proyecto, compartida por todos los modelos. Vive en `.kravn/memory`, dentro del proyecto.
//!
//! - `MEMORY.md` y las notas: las escriben los modelos, en el formato de Claude Code.
//! - `journal/`: la escribe Kravn al terminar cada pedido, aunque el modelo no anote nada.
//!
//! Las notas viajan con el repositorio. La bitácora no: guarda los pedidos tal como se escribieron.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use kravn_protocol::{Event, ProviderId};
use serde_json::{json, Value};

const INDEX: &str = "MEMORY.md";
const IMPORTED: &str = ".imported.json";
const IGNORE: &str = "# The journal keeps your requests as you wrote them, so it stays on this computer.\n# Remove these lines to share it too.\n/memory/journal/\n/memory/.imported.json\n";
/// Lo que escribían las primeras versiones, que dejaba toda la memoria fuera de git.
const OLD_IGNORE: &str = "# Kravn Code project memory. Delete this file to share it through git.\n*\n";
/// Lo que se manda en cada conversación nueva: suficiente para ubicarse sin llenar un modelo local.
const INDEX_LINES: usize = 200;
const RECENT_ENTRIES: usize = 8;
const RECENT_CHARS: usize = 5000;
const FIELD_CHARS: usize = 700;

/// Lo que recibe un modelo al empezar.
#[derive(Debug, Clone)]
pub struct Memory {
    pub dir: PathBuf,
    /// Claude Code ya lee y escribe el índice por su cuenta: recibe solo lo que le falta.
    pub text: String,
}

/// Carpeta a la que pertenece la memoria: la que ya la tiene, el repositorio o la carpeta abierta.
pub fn root(home: &Path, cwd: &Path) -> Option<PathBuf> {
    let inside = || cwd.ancestors().take_while(|d| *d != home);
    let root = inside().find(|d| d.join(".kravn/memory").is_dir()).or_else(|| inside().find(|d| d.join(".git").exists())).unwrap_or(cwd);
    (root != home && root.parent().is_some()).then(|| root.into())
}

fn folder(root: &Path) -> PathBuf {
    root.join(".kravn/memory")
}

/// Crea la memoria si falta, trae lo nuevo que haya anotado Claude Code y arma lo que recibe el modelo.
pub fn open(home: &Path, root: &Path, provider: ProviderId, model: &str) -> Result<Memory> {
    let dir = folder(root);
    std::fs::create_dir_all(dir.join("journal"))?;
    write_ignore(root)?;
    if !dir.join(INDEX).exists() {
        std::fs::write(dir.join(INDEX), "")?;
    }
    let personal = import(&claude_folder(home, root), &dir)?;
    let text = context(&dir, provider, model, &personal);
    Ok(Memory { dir, text })
}

/// Después de la primera vez, si el usuario lo borra o lo cambia, queda como lo dejó.
pub(crate) fn write_ignore(root: &Path) -> Result<()> {
    let ignore = root.join(".kravn/.gitignore");
    let first = !folder(root).join(INDEX).exists() && !root.join(".kravn/imported.json").exists();
    if (first && !ignore.exists()) || std::fs::read_to_string(&ignore).is_ok_and(|t| t == OLD_IGNORE) {
        std::fs::create_dir_all(root.join(".kravn"))?;
        std::fs::write(&ignore, IGNORE)?;
    }
    Ok(())
}

fn context(dir: &Path, provider: ProviderId, model: &str, personal: &[String]) -> String {
    let today = chrono::Local::now().format("%Y-%m-%d");
    let mut out = format!(
        "# Memoria del proyecto\n\n\
         Este proyecto tiene una memoria compartida entre todos los modelos que trabajan en él, en `{}`. \
         Puede estar desactualizada: vale lo que diga el usuario y, entre dos notas que se contradicen, la más nueva.\n",
        dir.display()
    );
    let claude = provider == ProviderId::Claude;
    if !claude {
        out.push_str(
            "Cuando se tome una decisión, se fije una convención o aparezca algo que otro modelo deba saber, \
             creá o actualizá una nota corta `.md` en esa carpeta y agregá su línea al índice `MEMORY.md`: \
             `- [Título](archivo.md) — resumen`. Si solo podés leer, no lo intentes.\n",
        );
    }
    out.push_str(&format!(
        "Esas notas se comparten con el repositorio: no guardes ahí claves, datos personales ni lo que ya dice el código. Terminá cada nota con `Actualizado: {today}, {model}`.\n"
    ));
    if !claude {
        let index = std::fs::read_to_string(dir.join(INDEX)).unwrap_or_default();
        let index: Vec<&str> = index.lines().filter(|l| !l.trim().is_empty()).take(INDEX_LINES).collect();
        if !index.is_empty() {
            out.push_str(&format!("\n## Índice\n\nAbrí una nota completa solo si la necesitás.\n\n{}\n", index.join("\n")));
        }
    } else if !personal.is_empty() {
        out.push_str(&format!("\n## Notas sobre el usuario\n\nSon personales: no las copies a la memoria del proyecto.\n\n{}\n", personal.join("\n")));
    }
    let recent = recent(dir);
    if !recent.is_empty() {
        out.push_str(&format!("\n## Últimos trabajos, con cualquier modelo\n\n{recent}\n"));
    }
    out
}

/// Las últimas entradas de la bitácora, de la más vieja a la más nueva.
fn recent(dir: &Path) -> String {
    let mut days: Vec<PathBuf> = std::fs::read_dir(dir.join("journal")).into_iter().flatten().flatten().map(|e| e.path()).collect();
    days.retain(|p| p.extension().is_some_and(|e| e == "md"));
    days.sort();
    let mut found: Vec<String> = vec![];
    let mut size = 0;
    for day in days.iter().rev() {
        let text = std::fs::read_to_string(day).unwrap_or_default();
        let entries: Vec<&str> = text.split("\n## ").skip(1).collect();
        for entry in entries.iter().rev() {
            let entry = format!("### {} {}", day.file_stem().unwrap_or_default().to_string_lossy(), entry.trim());
            size += entry.chars().count();
            if found.len() == RECENT_ENTRIES || size > RECENT_CHARS {
                found.reverse();
                return found.join("\n\n");
            }
            found.push(entry);
        }
    }
    found.reverse();
    found.join("\n\n")
}

/// Claude Code guarda la memoria de cada proyecto en una carpeta con la ruta como nombre.
fn claude_folder(home: &Path, root: &Path) -> PathBuf {
    let name: String = root.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    home.join(".claude/projects").join(name).join("memory")
}

/// Copia las notas nuevas o cambiadas, sin tocar el original ni pisar una versión más reciente.
/// Devuelve las líneas de las notas sobre el usuario, que no se copian al proyecto.
fn import(from: &Path, dir: &Path) -> Result<Vec<String>> {
    let index = std::fs::read_to_string(from.join(INDEX)).unwrap_or_default();
    let line_of = |name: &str| index.lines().find(|l| l.contains(&format!("({name})"))).map(str::to_string);
    let mut seen: Value = std::fs::read(dir.join(IMPORTED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
    let mut lines = vec![];
    let mut personal = vec![];
    let mut notes: Vec<PathBuf> = std::fs::read_dir(from).into_iter().flatten().flatten().map(|e| e.path()).collect();
    notes.sort();
    for note in notes {
        let name = note.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name == INDEX || !name.ends_with(".md") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&note) else { continue };
        if about_user(&text) {
            personal.push(format!("- {} ({})", line_of(&name).unwrap_or(name).trim_start_matches("- "), note.display()));
            continue;
        }
        let changed = modified(&note);
        if seen[&name].as_u64() == Some(changed) {
            continue;
        }
        let target = dir.join(&name);
        if !target.exists() || modified(&target) < changed {
            std::fs::write(&target, text)?;
            lines.push((name.clone(), line_of(&name).unwrap_or_else(|| format!("- [{name}]({name})"))));
        }
        seen[&name] = json!(changed);
    }
    if !lines.is_empty() {
        let mut own = std::fs::read_to_string(dir.join(INDEX)).unwrap_or_default();
        for (name, line) in lines {
            if !own.contains(&format!("({name})")) {
                if !own.is_empty() && !own.ends_with('\n') {
                    own.push('\n');
                }
                own.push_str(&format!("{line}\n"));
            }
        }
        std::fs::write(dir.join(INDEX), own)?;
        std::fs::write(dir.join(IMPORTED), seen.to_string())?;
    }
    Ok(personal)
}

fn about_user(note: &str) -> bool {
    let head = note.strip_prefix("---").and_then(|t| t.split("\n---").next()).unwrap_or_default();
    head.lines().any(|l| l.trim() == "type: user")
}

fn modified(path: &Path) -> u64 {
    let time = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64)
}

/// Junta lo que pasa durante un pedido para anotarlo en la bitácora.
#[derive(Debug, Default)]
pub struct Record {
    pub root: PathBuf,
    pub who: String,
    pub request: String,
    answer: String,
    files: Vec<String>,
}

impl Record {
    pub fn new(root: PathBuf, who: String, request: String) -> Self {
        Record { root, who, request, ..Default::default() }
    }

    pub fn observe(&mut self, e: &Event) {
        match e {
            Event::Text { delta, .. } => self.answer.push_str(delta),
            // Lo que el modelo dice entre pasos no es el resultado.
            Event::Tool { done: false, .. } => self.answer.clear(),
            _ => self.files_of(e),
        }
    }

    /// Solo los archivos: lo que escribe un agente no es la respuesta.
    pub fn files_of(&mut self, e: &Event) {
        if let Event::Tool { title, detail, done: true, ok: true, .. } = e {
            for f in changed(&self.root, title, detail) {
                if !self.files.contains(&f) {
                    self.files.push(f);
                }
            }
        }
    }

    /// Agrega la entrada al archivo del día. Un pedido sin respuesta ni cambios no se anota.
    pub fn save(self) -> Result<()> {
        if self.answer.trim().is_empty() && self.files.is_empty() {
            return Ok(());
        }
        let now = chrono::Local::now();
        let mut entry = format!("\n## {} · {}\n\n- Request: {}\n", now.format("%H:%M"), self.who, field(&self.request));
        if !self.files.is_empty() {
            entry.push_str(&format!("- Files: {}\n", self.files.join(", ")));
        }
        if !self.answer.trim().is_empty() {
            entry.push_str(&format!("- Result: {}\n", field(&self.answer)));
        }
        let dir = folder(&self.root).join("journal");
        std::fs::create_dir_all(&dir)?;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{}.md", now.format("%Y-%m-%d"))))?;
        // Una sola escritura: puede haber varias ventanas anotando a la vez.
        file.write_all(entry.as_bytes())?;
        Ok(())
    }
}

/// Archivos del proyecto que cambió una acción, con ruta relativa.
pub fn changed(root: &Path, title: &str, detail: &str) -> Vec<String> {
    let paths: Vec<&str> = match title.split_once(' ') {
        Some(("Editar" | "Escribir", path)) => vec![path],
        _ if title == "Cambios en archivos" => detail.lines().filter(|l| Path::new(l).is_absolute()).collect(),
        _ => vec![],
    };
    let relative = paths.into_iter().filter_map(|p| Path::new(p).strip_prefix(root).ok());
    relative.filter(|p| !p.starts_with(".kravn")).map(crate::os::slashes).collect()
}

/// En una línea, corto y sin claves.
fn field(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().map(|w| if secret(w) { "[clave]" } else { w }).collect();
    let line = words.join(" ");
    if line.chars().count() <= FIELD_CHARS { line } else { format!("{}…", line.chars().take(FIELD_CHARS).collect::<String>()) }
}

/// Formas conocidas de claves. No reconoce una contraseña escrita como texto común.
fn secret(word: &str) -> bool {
    const KNOWN: [&str; 11] = ["sk-", "sk_", "ghp_", "gho_", "github_pat_", "glpat-", "xoxb-", "xoxp-", "AKIA", "AIza", "eyJ"];
    const NAMES: [&str; 7] = ["password", "passwd", "secret", "token", "api_key", "apikey", "clave"];
    let clean = |s: &str| s.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_string();
    let parts = word.split(['=', ':', '"', '\'', '`', '(', ')', ',']).map(clean);
    if parts.into_iter().any(|p| p.len() >= 16 && KNOWN.iter().any(|k| p.starts_with(k))) {
        return true;
    }
    word.split_once('=').is_some_and(|(name, value)| !value.is_empty() && NAMES.iter().any(|n| name.to_lowercase().contains(n)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn tool(title: &str, detail: &str, ok: bool) -> Event {
        Event::Tool { chat: "c".into(), id: "1".into(), title: title.into(), detail: detail.into(), done: true, ok, about: String::new(), output: String::new() }
    }

    #[test]
    fn memory_belongs_to_the_repository() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        put(repo.join("app/x"), "");
        assert_eq!(root(home.path(), &repo.join("app")), Some(repo.join("app")));
        put(repo.join(".git/HEAD"), "");
        assert_eq!(root(home.path(), &repo.join("app")), Some(repo.clone()));
        assert_eq!(root(home.path(), home.path()), None);
    }

    #[test]
    fn what_one_model_does_reaches_the_others() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        put(repo.join("a.rs"), "");
        open(home.path(), &repo, ProviderId::Claude, "opus").unwrap();
        let mut r = Record::new(repo.clone(), "Claude opus".into(), "elegí la base, token=abc123".into());
        r.observe(&Event::Text { chat: "c".into(), delta: "voy a mirar".into() });
        r.observe(&Event::Tool { chat: "c".into(), id: "1".into(), title: "x".into(), detail: String::new(), done: false, ok: true, about: String::new(), output: String::new() });
        r.observe(&tool(&format!("Editar {}", repo.join("src/ñ.rs").display()), "", true));
        r.observe(&tool(&format!("Editar {}", repo.join("no.rs").display()), "", false));
        r.observe(&tool("Cambios en archivos", &format!("{}\n+/etc/x\n/etc/passwd", repo.join("b.rs").display()), true));
        r.observe(&Event::Text { chat: "c".into(), delta: "Usamos Postgres".into() });
        r.save().unwrap();
        put(folder(&repo).join(INDEX), "- [Base](base.md) — Postgres\n");
        let text = open(home.path(), &repo, ProviderId::Codex, "gpt").unwrap().text;
        assert!(text.contains("(base.md) — Postgres") && text.contains("Claude opus") && text.contains("Result: Usamos Postgres"), "{text}");
        assert!(text.contains("Files: src/ñ.rs, b.rs\n") && !text.contains("abc123") && !text.contains("voy a mirar"), "{text}");
        // Claude Code lee el índice solo.
        let text = open(home.path(), &repo, ProviderId::Claude, "opus").unwrap().text;
        assert!(!text.contains("(base.md)") && text.contains("Usamos Postgres"), "{text}");
    }

    #[test]
    fn imports_claude_notes_once_and_keeps_personal_ones_out() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("mi repo");
        std::fs::create_dir_all(&repo).unwrap();
        let from = claude_folder(home.path(), &repo);
        assert!(crate::os::slashes(&from).contains("-mi-repo/memory"));
        put(from.join(INDEX), "- [A](a.md) — uno\n- [Yo](yo.md) — paga dos planes\n");
        put(from.join("a.md"), "nota");
        put(from.join("yo.md"), "---\nmetadata:\n  type: user\n---\nx");
        let c = open(home.path(), &repo, ProviderId::Claude, "opus").unwrap();
        assert!(c.dir.join("a.md").exists() && !c.dir.join("yo.md").exists());
        assert!(c.text.contains("paga dos planes"));
        assert_eq!(std::fs::read_to_string(c.dir.join(INDEX)).unwrap(), "- [A](a.md) — uno\n");
        // Una nota borrada en el proyecto no vuelve, y lo personal no llega a otros modelos.
        std::fs::remove_file(c.dir.join("a.md")).unwrap();
        let c = open(home.path(), &repo, ProviderId::Codex, "gpt").unwrap();
        assert!(!c.dir.join("a.md").exists() && !c.text.contains("paga dos planes"));
    }

    #[test]
    fn notes_travel_with_git_and_the_journal_does_not() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("r");
        open(home.path(), &repo, ProviderId::Ollama, "q").unwrap();
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
        git(&["init", "-q"]);
        put(repo.join(".kravn/memory/journal/2026-01-01.md"), "x");
        put(repo.join(".kravn/memory/nota.md"), "x");
        put(repo.join(".kravn/skills/s/SKILL.md"), "x");
        let seen = String::from_utf8(git(&["ls-files", "-o", "--exclude-standard"]).stdout).unwrap();
        assert_eq!(seen, ".kravn/.gitignore\n.kravn/memory/MEMORY.md\n.kravn/memory/nota.md\n.kravn/skills/s/SKILL.md\n");
        // El de las primeras versiones se actualiza; uno del usuario o borrado, no.
        let ignore = repo.join(".kravn/.gitignore");
        let after = |text: Option<&str>| {
            match text {
                Some(t) => put(ignore.clone(), t),
                None => std::fs::remove_file(&ignore).unwrap(),
            }
            open(home.path(), &repo, ProviderId::Ollama, "q").unwrap();
            std::fs::read_to_string(&ignore).ok()
        };
        assert_eq!(after(Some(OLD_IGNORE)).as_deref(), Some(IGNORE));
        assert_eq!(after(Some("*\n")).as_deref(), Some("*\n"));
        assert_eq!(after(None), None);
    }

    #[test]
    fn hides_known_keys() {
        assert_eq!(field("usá sk-ejemplo-de-clave-falsa y API_KEY=x9 en\nel token nuevo"), "usá [clave] y [clave] en el token nuevo");
        assert!(field(&"ñ ".repeat(2000)).chars().count() <= FIELD_CHARS + 1);
    }
}
