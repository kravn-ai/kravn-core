//! Búsqueda de archivos para `@`, respetando `.gitignore`.

use std::path::Path;

const MAX_SCAN: usize = 50_000;
const MAX_RESULTS: usize = 20;

fn walk(root: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    // Una carpeta con varios repositorios adentro no es uno: sus `.gitignore` valen igual.
    let walk = ignore::WalkBuilder::new(root).hidden(false).require_git(false).filter_entry(|e| e.file_name() != ".git" && e.file_name() != "node_modules").build();
    walk.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())).take(MAX_SCAN)
}

/// Archivos que cambiaron desde `start`, con la hora del cambio.
pub fn since(root: &Path, start: u64) -> Vec<(String, u64)> {
    let changed = |e: ignore::DirEntry| {
        let at = e.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let path = e.path().strip_prefix(root).ok()?;
        (at >= start && !path.starts_with(".kravn")).then(|| (path.to_string_lossy().into_owned(), at))
    };
    walk(root).filter_map(changed).collect()
}

pub fn find(cwd: &Path, query: &str) -> Vec<String> {
    let query = query.to_lowercase();
    let mut found: Vec<(bool, usize, String)> = walk(cwd)
        .filter_map(|e| {
            let path = e.path().strip_prefix(cwd).ok()?.to_string_lossy().into_owned();
            let lower = path.to_lowercase();
            if !lower.contains(&query) {
                return None;
            }
            // Primero los que coinciden en el nombre, después los de ruta más corta.
            let in_name = lower.rsplit('/').next().is_some_and(|n| n.contains(&query));
            Some((!in_name, path.len(), path))
        })
        .collect();
    found.sort();
    found.into_iter().take(MAX_RESULTS).map(|f| f.2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_build_leaves_is_not_someone_s_work() {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [("app/.gitignore", "/target\n"), ("app/target/debug/a.d", "x"), ("app/node_modules/a.js", "x"), ("app/src/a.rs", "x")] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut seen: Vec<String> = since(dir.path(), 0).into_iter().map(|f| f.0).collect();
        seen.sort();
        assert_eq!(seen, ["app/.gitignore", "app/src/a.rs"]);
        assert_eq!(find(dir.path(), "a."), ["app/src/a.rs"]);
    }

    #[test]
    fn matches_names_first_and_respects_gitignore() {
        let d = tempfile::tempdir().unwrap();
        for f in ["login/otro.rs", "src/login.rs", "target/login.rs"] {
            std::fs::create_dir_all(d.path().join(f).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(f), "").unwrap();
        }
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::write(d.path().join(".gitignore"), "target\n").unwrap();
        assert_eq!(find(d.path(), "LOGIN"), ["src/login.rs", "login/otro.rs"]);
    }
}
