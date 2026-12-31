//! Reglas de todas las herramientas: `AGENTS.md`, `CLAUDE.md`, `.kravn/rules` y las demás.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::skills::{entries, field, roots, split, top};

/// Quién va a leer: cada programa ya carga algunas reglas por su cuenta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    Claude,
    Codex,
    Antigravity,
    /// Motor incluido, para modelos locales con herramientas.
    Engine,
    /// Modelo local sin herramientas: no puede abrir archivos.
    Chat,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub path: PathBuf,
    pub text: String,
    /// Archivos a los que se limita, tal como los escribió el usuario.
    pub only_for: Option<String>,
    /// El programa la carga solo.
    pub native: bool,
}

const MAX_IMPORTS: usize = 5;
const MAX_NESTED: usize = 40;
const MAX_VISITED: usize = 20_000;

/// De lo más general a lo más cercano a la carpeta abierta, sin repetir archivo ni contenido.
pub fn collect(home: &Path, cwd: &Path, reader: Reader) -> Vec<Rule> {
    let folders = roots(home, cwd);
    let has_claude = folders.iter().filter(|d| *d != home).any(|d| ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"].iter().any(|f| d.join(f).is_file()));
    let mut all = vec![];
    for root in folders.iter().rev() {
        let own = root == home;
        let files: &[&str] = if own {
            &[".claude/CLAUDE.md", ".codex/AGENTS.md", ".gemini/GEMINI.md"]
        } else {
            &["AGENTS.md", "CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md", "GEMINI.md"]
        };
        for name in files {
            let native = match reader {
                Reader::Claude if *name == "AGENTS.md" => root == cwd && !has_claude,
                Reader::Claude => name.contains("CLAUDE"),
                Reader::Codex => name.contains("AGENTS"),
                Reader::Antigravity => name.contains("GEMINI") || *name == "AGENTS.md",
                Reader::Engine => !own && *name == "AGENTS.md",
                Reader::Chat => false,
            };
            let limit = if own { home } else { top(cwd) };
            read(&root.join(name), native, limit, 0, &mut all);
        }
        for dir in [".claude/rules", ".kravn/rules"] {
            let native = reader == Reader::Claude && dir.starts_with(".claude");
            let mut found = vec![];
            markdown(&root.join(dir), &mut found);
            for path in found {
                // La copia de Kravn es la que vale, salvo para el programa que carga la suya igual.
                let copy = path.strip_prefix(root.join(".claude/rules")).ok().map(|rel| root.join(".kravn/rules").join(rel));
                if !native && copy.is_some_and(|c| c.is_file()) {
                    continue;
                }
                read(&path, native, root, MAX_IMPORTS, &mut all);
            }
        }
    }
    let mut paths = HashSet::new();
    let mut texts = HashSet::new();
    let mut fresh = |r: &Rule| paths.insert(r.path.canonicalize().unwrap_or(r.path.clone())) & texts.insert(r.text.clone());
    // Primero lo que el programa ya carga: el resto se compara contra eso.
    let native: Vec<bool> = all.iter().map(|r| r.native && fresh(r)).collect();
    let keep: Vec<bool> = all.iter().zip(native).map(|(r, n)| n || (!r.native && fresh(r))).collect();
    let mut keep = keep.into_iter();
    all.retain(|_| keep.next().unwrap_or(false));
    all
}

/// Lee una regla y, después, las que incluye con `@ruta`, como hace Claude Code.
/// `limit` evita que un repositorio ajeno incluya archivos de fuera, como una clave.
fn read(path: &Path, native: bool, limit: &Path, depth: usize, out: &mut Vec<Rule>) {
    let Ok(file) = std::fs::read_to_string(path) else { return };
    let (head, body) = split(&file);
    let is_claude = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("CLAUDE"));
    let imports = if depth < MAX_IMPORTS && (is_claude || depth > 0) { imports(body, path, limit) } else { vec![] };
    let only_imports = !imports.is_empty() && body.lines().all(|l| l.trim().is_empty() || l.trim().starts_with('@'));
    if !body.trim().is_empty() && !only_imports {
        let only_for = field(head, "paths").map(|p| p.replace(['"', '\'', '[', ']'], "").trim().trim_start_matches("- ").replace(" - ", ", ")).filter(|p| !p.is_empty());
        out.push(Rule { path: path.into(), text: body.trim().into(), only_for, native });
    }
    for import in imports {
        read(&import, native, limit, depth + 1, out);
    }
}

fn imports(body: &str, from: &Path, limit: &Path) -> Vec<PathBuf> {
    let mut code = false;
    let mut found = vec![];
    let Ok(limit) = crate::os::real(limit) else { return found };
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
        }
        if code {
            continue;
        }
        for word in line.split_whitespace().filter_map(|w| w.strip_prefix('@')) {
            let word = word.trim_end_matches([',', ';', ')', ':']);
            let base = from.parent().unwrap_or(from);
            let target = [word, word.trim_end_matches('.')].iter().map(|w| base.join(w)).find(|p| p.is_file());
            if let Some(path) = target.and_then(|p| crate::os::real(&p).ok()).filter(|p| p.starts_with(&limit)) {
                found.push(path);
            }
        }
    }
    found
}

fn markdown(dir: &Path, out: &mut Vec<PathBuf>) {
    for path in entries(dir) {
        if path.is_dir() {
            if !path.is_symlink() {
                markdown(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

/// Reglas de subcarpetas que el programa no va a encontrar solo: se listan para abrirlas al trabajar ahí.
pub fn nested(home: &Path, cwd: &Path, reader: Reader) -> Vec<PathBuf> {
    if reader == Reader::Chat || cwd == home {
        return vec![];
    }
    let skip = |e: &ignore::DirEntry| !matches!(e.file_name().to_str(), Some("node_modules" | "target" | "vendor" | "dist"));
    let walk = ignore::WalkBuilder::new(cwd).max_depth(Some(5)).filter_entry(skip).build();
    let mut found: Vec<PathBuf> = walk
        .take(MAX_VISITED)
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| p.parent() != Some(cwd))
        .filter(|p| match p.file_name().and_then(|n| n.to_str()) {
            Some("AGENTS.md") => reader != Reader::Claude || !p.with_file_name("CLAUDE.md").exists(),
            Some("CLAUDE.md") => reader != Reader::Claude,
            _ => false,
        })
        .take(MAX_NESTED)
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Textos que Kravn tiene que entregar, y los que el programa ya carga.
    fn texts(home: &Path, cwd: &Path, reader: Reader) -> (Vec<String>, Vec<String>) {
        let (native, sent): (Vec<Rule>, Vec<Rule>) = collect(home, cwd, reader).into_iter().partition(|r| r.native);
        let text = |v: Vec<Rule>| v.into_iter().map(|r| r.text).collect();
        (text(sent), text(native))
    }

    #[test]
    fn each_program_receives_only_what_it_does_not_load() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let (h, r) = (home.path(), repo.path());
        put(h, ".claude/rules/yo.md", "personal");
        put(h, ".codex/AGENTS.md", "codex personal");
        put(r, ".git/HEAD", "");
        put(r, "AGENTS.md", "comun");
        put(r, "CLAUDE.md", "de claude");
        put(r, ".kravn/rules/k.md", "de kravn");
        put(r, "app/x", "");
        let app = r.join("app");
        assert_eq!(texts(h, &app, Reader::Claude), (vec!["codex personal".into(), "comun".into(), "de kravn".into()], vec!["personal".into(), "de claude".into()]));
        assert_eq!(texts(h, &app, Reader::Codex), (vec!["personal".into(), "de claude".into(), "de kravn".into()], vec!["codex personal".into(), "comun".into()]));
        assert_eq!(texts(h, &app, Reader::Engine).1, ["comun"]);
        assert_eq!(texts(h, &app, Reader::Chat).0, ["codex personal", "personal", "comun", "de claude", "de kravn"]);
        // Sin CLAUDE.md, Claude Code lee AGENTS.md solo.
        std::fs::remove_file(r.join("CLAUDE.md")).unwrap();
        assert!(texts(h, r, Reader::Claude).1.contains(&"comun".into()));
    }

    #[test]
    fn imports_and_copies_are_not_repeated() {
        let home = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        let r = &base.path().join("repo");
        put(base.path(), "clave.md", "SECRETO");
        put(r, "AGENTS.md", "comun");
        put(r, "CLAUDE.md", "@AGENTS.md\n@docs/a.md.\n@../clave.md");
        put(r, "docs/a.md", "ver @b.md y `x`\n```\n@c.md\n```");
        put(r, "docs/b.md", "b");
        put(r, "docs/c.md", "c");
        put(r, "GEMINI.md", "comun\n");
        let (sent, native) = texts(home.path(), r, Reader::Codex);
        assert_eq!(native, ["comun"]);
        assert_eq!(sent, ["ver @b.md y `x`\n```\n@c.md\n```", "b"]);
        assert_eq!(texts(home.path(), r, Reader::Claude).0, Vec::<String>::new());
    }

    #[test]
    fn scoped_and_nested_rules() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        put(repo.path(), ".claude/rules/api.md", "---\npaths:\n  - \"src/api/**\"\n  - \"*.ts\"\n---\nvalidar");
        put(repo.path(), "a/AGENTS.md", "x");
        put(repo.path(), "a/CLAUDE.md", "x");
        put(repo.path(), "b/AGENTS.md", "x");
        put(repo.path(), "node_modules/p/AGENTS.md", "x");
        assert_eq!(collect(home.path(), repo.path(), Reader::Codex)[0].only_for.as_deref(), Some("src/api/**, *.ts"));
        assert_eq!(nested(home.path(), repo.path(), Reader::Claude), [repo.path().join("b/AGENTS.md")]);
        assert_eq!(nested(home.path(), repo.path(), Reader::Codex).len(), 3);
        assert!(nested(repo.path(), repo.path(), Reader::Codex).is_empty());
    }
}
