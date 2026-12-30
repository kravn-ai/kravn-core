//! Copias del proyecto antes y después de cada pedido, para ver qué cambió y poder deshacerlo.
//!
//! Usa git con un depósito propio en la carpeta de datos de Kravn: no toca el git del proyecto, respeta su
//! `.gitignore` y registra también lo que cambia un comando de terminal.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use kravn_protocol::Change;

use crate::detect::Env;
use crate::os;

/// Un archivo nuevo más grande que esto no se copia.
const MAX_NEW: u64 = 20 << 20;
const MAX_CHANGES: usize = 300;
/// Por si el proyecto no tiene `.gitignore`.
const EXCLUDE: &str = "node_modules/\ntarget/\n.venv/\nvenv/\n__pycache__/\ndist/\nbuild/\n.next/\n.DS_Store\n.kravn/memory/\n";
/// Los archivos se copian tal cual, sin conversiones ni filtros como LFS.
const ATTRIBUTES: &str = "* -filter -text -ident -working-tree-encoding\n";

#[derive(Debug, Clone)]
pub struct Store {
    git: PathBuf,
    dir: PathBuf,
    root: PathBuf,
    index: PathBuf,
}

pub fn git_program(env: &Env) -> Option<PathBuf> {
    let git = env.find("git")?;
    // El de macOS sin las herramientas instaladas abre una ventana para instalarlas.
    let stub = cfg!(target_os = "macos") && git == Path::new("/usr/bin/git") && !Command::new("/usr/bin/xcode-select").arg("-p").output().is_ok_and(|o| o.status.success());
    (!stub).then_some(git)
}

impl Store {
    pub fn open(env: &Env, data: &Path, root: &Path, chat: &str) -> Result<Self> {
        let git = git_program(env).context("Para deshacer cambios hace falta git")?;
        let name = crate::import::hash(root.to_string_lossy().as_bytes());
        let dir = data.join("snapshots").join(name);
        let s = Store { git, index: dir.join(format!("index-{chat}")), dir, root: root.into() };
        if !s.dir.join("HEAD").exists() {
            os::private_dir(&s.dir)?;
            s.run(&["init", "-q"])?;
            for (k, v) in [("core.autocrlf", "false"), ("core.safecrlf", "false"), ("core.fsmonitor", "false"), ("core.quotepath", "false"), ("gc.auto", "0")] {
                s.run(&["config", k, v])?;
            }
            std::fs::create_dir_all(s.dir.join("info"))?;
            std::fs::write(s.dir.join("info/exclude"), EXCLUDE)?;
            std::fs::write(s.dir.join("info/attributes"), ATTRIBUTES)?;
        }
        if !s.index.exists() {
            // Empezar de la lista de git del proyecto evita leer de nuevo todos los archivos.
            let base = [s.dir.join("index-base"), root.join(".git/index")].into_iter().find(|p| p.is_file());
            let objects = root.join(".git/objects");
            if objects.is_dir() {
                std::fs::create_dir_all(s.dir.join("objects/info"))?;
                std::fs::write(s.dir.join("objects/info/alternates"), format!("{}\n", os::slashes(&objects)))?;
            }
            if let Some(base) = base {
                std::fs::copy(base, &s.index)?;
            }
        }
        Ok(s)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.git);
        for (k, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
            c.env_remove(k);
        }
        c.args(args).current_dir(&self.root).stdin(Stdio::null());
        c.env("GIT_DIR", &self.dir).env("GIT_WORK_TREE", &self.root).env("GIT_INDEX_FILE", &self.index).env("GIT_OPTIONAL_LOCKS", "0");
        c
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.command(args).output()?;
        if !out.status.success() {
            bail!("git {}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

    /// Guarda el estado actual y devuelve su identificador.
    pub fn take(&self) -> Result<String> {
        self.add().or_else(|_| {
            // Una lista copiada puede venir en un formato que no sirve: se arma de cero.
            let _ = std::fs::remove_file(&self.index);
            self.add()
        })?;
        Ok(String::from_utf8(self.run(&["write-tree"])?)?.trim().into())
    }

    fn add(&self) -> Result<()> {
        let new = self.run(&["ls-files", "-o", "--exclude-standard", "-z"])?;
        let big = new.split(|b| *b == 0).filter_map(|p| std::str::from_utf8(p).ok()).filter(|p| {
            !p.is_empty() && self.root.join(p).symlink_metadata().is_ok_and(|m| m.len() > MAX_NEW)
        });
        let mut args: Vec<String> = ["add", "-A", "--", "."].map(Into::into).into();
        args.extend(big.map(|p| format!(":(exclude,top,literal){p}")));
        self.run(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
        Ok(())
    }

    pub fn changes(&self, before: &str, after: &str) -> Result<Vec<Change>> {
        if before == after {
            return Ok(vec![]);
        }
        let out = self.run(&["diff-tree", "-r", "--numstat", "-z", "--no-renames", id(before)?, id(after)?])?;
        let text = String::from_utf8_lossy(&out);
        Ok(text.split('\0').filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            // Un archivo que no es texto dice "-".
            let (added, removed) = (p.next()?.parse().unwrap_or(0), p.next()?.parse().unwrap_or(0));
            Some(Change { path: p.next()?.into(), added, removed })
        }).take(MAX_CHANGES).collect())
    }

    /// Contenido y permisos en una copia. `None`: no existía.
    pub fn read(&self, tree: &str, path: &str) -> Result<Option<(String, Vec<u8>)>> {
        let out = self.run(&["ls-tree", "-z", "--full-tree", id(tree)?, "--", inside(path)?])?;
        let line = String::from_utf8_lossy(&out);
        let Some((mode, rest)) = line.split_once(' ') else { return Ok(None) };
        let blob = rest.split_once(' ').and_then(|(kind, r)| (kind == "blob").then_some(r)).and_then(|r| r.split('\t').next()).context("No es un archivo")?;
        Ok(Some((mode.into(), self.run(&["cat-file", "blob", blob])?)))
    }

    /// Lleva los archivos de como están en `from` a como están en `to`. Un archivo que cambió después no se
    /// toca. Devuelve los que cambió y, de los demás, el motivo.
    pub fn restore(&self, from: &str, to: &str, paths: &[String]) -> (Vec<String>, Vec<String>) {
        let (mut done, mut kept) = (vec![], vec![]);
        for path in paths {
            match self.restore_one(from, to, path) {
                Ok(()) => done.push(path.clone()),
                Err(e) => kept.push(format!("{path}: {e:#}")),
            }
        }
        (done, kept)
    }

    fn restore_one(&self, from: &str, to: &str, path: &str) -> Result<()> {
        let file = self.root.join(inside(path)?);
        let (old, new) = (self.read(from, path)?, self.read(to, path)?);
        let meta = file.symlink_metadata().ok();
        let link = |m: &Option<(String, Vec<u8>)>| m.as_ref().is_some_and(|m| m.0 == "120000");
        if link(&old) || link(&new) || meta.as_ref().is_some_and(|m| !m.is_file()) {
            bail!("es un enlace o una carpeta");
        }
        // Una carpeta que es un enlace llevaría a escribir fuera del proyecto.
        let mut near = file.parent();
        while let Some(d) = near.filter(|d| !d.exists()) {
            near = d.parent();
        }
        let real = near.context("sin carpeta")?.canonicalize()?;
        if !real.starts_with(self.root.canonicalize()?) {
            bail!("queda fuera del proyecto");
        }
        let now = meta.map(|_| std::fs::read(&file)).transpose()?;
        // En Windows, git suele guardar `\n` y dejar `\r\n` en la carpeta: se compara y se escribe como está el archivo.
        let has = |b: &[u8]| b.windows(2).any(|w| w == b"\r\n");
        let crlf = now.as_deref().is_some_and(has) && old.as_ref().is_some_and(|o| !has(&o.1));
        let seen = if crlf { now.map(|n| replace(&n, b"\r\n", b"\n")) } else { now };
        if seen != old.map(|o| o.1) {
            bail!("cambió después, así que lo dejé como está");
        }
        match new {
            None => std::fs::remove_file(&file)?,
            Some((_, data)) if data.starts_with(b"version https://git-lfs") => bail!("está guardado con Git LFS"),
            Some((mode, data)) => {
                std::fs::create_dir_all(file.parent().context("sin carpeta")?)?;
                std::fs::write(&file, if crlf && !has(&data) { replace(&data, b"\n", b"\r\n") } else { data })?;
                os::set_executable(&file, mode == "100755")?;
            }
        }
        Ok(())
    }

    /// Deja la lista de archivos para la próxima conversación.
    pub fn close(&self) {
        let _ = std::fs::rename(&self.index, self.dir.join("index-base"));
        self.clean(std::time::Duration::from_secs(7 * 86_400), "30.days.ago");
    }

    /// Borra las copias viejas. Con otra conversación abierta no, porque usa la misma carpeta.
    fn clean(&self, every: std::time::Duration, older: &str) {
        let old = |p: &Path| p.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|e| e >= every);
        let mark = self.dir.join("cleaned");
        if mark.exists() && !old(&mark) {
            return;
        }
        let indexes = crate::skills::entries(&self.dir).into_iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("index-")));
        let (open, loose): (Vec<_>, Vec<_>) = indexes.partition(|p| !p.ends_with("index-base") && !p.ends_with("index-view") && !old(p));
        if !open.is_empty() || std::fs::write(&mark, "").is_err() {
            return;
        }
        // La lista guardada puede nombrar algo que se va a borrar: la próxima vez se arma de nuevo.
        loose.iter().for_each(|p| drop(std::fs::remove_file(p)));
        let _ = self.run(&["prune", &format!("--expire={older}")]);
    }
}

/// Los identificadores vuelven del panel: solo se aceptan los de git.
fn id(tree: &str) -> Result<&str> {
    if tree.len() < 40 || !tree.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("Copia inválida");
    }
    Ok(tree)
}

fn replace(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let (mut out, mut i) = (Vec::with_capacity(text.len()), 0);
    while i < text.len() {
        let hit = text[i..].starts_with(from);
        out.extend_from_slice(if hit { to } else { &text[i..=i] });
        i += if hit { from.len() } else { 1 };
    }
    out
}

fn inside(path: &str) -> Result<&str> {
    if path.is_empty() || !Path::new(path).components().all(|c| matches!(c, Component::Normal(_))) {
        bail!("Ruta inválida");
    }
    Ok(path)
}

/// Aplica un diff unificado, para mostrar cómo quedaría un archivo antes de aprobarlo.
pub fn apply(before: &str, diff: &str) -> Option<String> {
    let old: Vec<&str> = before.split_inclusive('\n').collect();
    let (mut out, mut at) = (String::new(), 0);
    let mut lines = diff.lines().peekable();
    while let Some(l) = lines.next() {
        let Some(h) = l.strip_prefix("@@ -") else { continue };
        let mut start = h.split([',', ' ']).next()?.parse::<usize>().ok()?;
        // Un bloque que solo agrega cuenta la línea anterior.
        let size = h.split(' ').next()?.split_once(',').map_or(Some(1), |s| s.1.parse::<usize>().ok())?;
        if size > 0 {
            start = start.checked_sub(1)?;
        }
        out.extend(old.get(at..start)?.iter().copied());
        at = start;
        while let Some(l) = lines.next_if(|l| !l.starts_with("@@ -")) {
            let bare = lines.peek().is_some_and(|n| n.starts_with("\\ No newline"));
            let text = l.get(1..).unwrap_or_default();
            match l.chars().next() {
                Some('+') => {
                    out.push_str(text);
                    if !bare {
                        out.push('\n');
                    }
                }
                Some('\\') => {}
                sign => {
                    let line = *old.get(at)?;
                    if line.trim_end_matches(['\n', '\r']) != text.trim_end_matches('\r') {
                        return None;
                    }
                    if sign != Some('-') {
                        out.push_str(line);
                    }
                    at += 1;
                }
            }
        }
    }
    out.extend(old.get(at..)?.iter().copied());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env { home: "/".into(), path: std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect(), ollama_url: String::new() }
    }

    #[test]
    fn old_copies_are_cleaned_only_when_nobody_uses_them() {
        let (data, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (now, week) = (std::time::Duration::ZERO, std::time::Duration::from_secs(600));
        std::fs::write(root.path().join("a"), "1").unwrap();
        let open = |c: &str| Store::open(&env(), data.path(), root.path(), c).unwrap();
        let (a, b) = (open("a"), open("b"));
        let (before, _) = (a.take().unwrap(), b.take().unwrap());
        a.clean(week, "now");
        assert!(a.read(&before, "a").unwrap().is_some());
        std::fs::remove_file(&b.index).unwrap();
        std::fs::remove_file(&a.index).unwrap();
        a.clean(now, "now");
        assert!(a.read(&before, "a").is_err());
        // Después de limpiar se sigue pudiendo copiar.
        assert_eq!(open("c").take().unwrap(), before);
    }

    #[test]
    fn undoing_keeps_the_line_endings_of_the_folder() {
        let (data, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = root.path().join("a.txt");
        // Como lo deja git en Windows: `\n` guardado y `\r\n` en la carpeta.
        std::fs::write(root.path().join(".gitattributes"), "* text=auto\n").unwrap();
        std::fs::write(&file, "uno\r\ndos\r\n").unwrap();
        let s = Store::open(&env(), data.path(), root.path(), "c").unwrap();
        let before = s.take().unwrap();
        std::fs::write(&file, "uno\r\nDOS\r\n").unwrap();
        let after = s.take().unwrap();
        assert_eq!(s.restore(&after, &before, &["a.txt".into()]), (vec!["a.txt".to_string()], vec![]));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "uno\r\ndos\r\n");
    }

    #[test]
    fn changes_can_be_undone_and_redone_without_losing_later_work() {
        let (data, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let put = |f: &str, t: &str| {
            let f = root.path().join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap()
        };
        let get = |f: &str| std::fs::read_to_string(root.path().join(f)).ok();
        put("a.txt", "uno\r\ndos\n");
        put("b.txt", "b\n");
        put("node_modules/x.js", "x");
        let s = Store::open(&env(), data.path(), root.path(), "c").unwrap();
        let before = s.take().unwrap();
        put("a.txt", "uno\r\nDOS\ntres\n");
        put("ñandú/nuevo.txt", "n\n");
        put("node_modules/x.js", "y");
        std::fs::remove_file(root.path().join("b.txt")).unwrap();
        let after = s.take().unwrap();
        let changes = s.changes(&before, &after).unwrap();
        assert_eq!(changes.iter().map(|c| (c.path.as_str(), c.added, c.removed)).collect::<Vec<_>>(), [("a.txt", 2, 1), ("b.txt", 0, 1), ("ñandú/nuevo.txt", 1, 0)]);
        let all: Vec<String> = changes.into_iter().map(|c| c.path).collect();
        assert_eq!(s.restore(&after, &before, &all), (all.clone(), vec![]));
        assert_eq!((get("a.txt").as_deref(), get("b.txt").as_deref(), get("ñandú/nuevo.txt")), (Some("uno\r\ndos\n"), Some("b\n"), None));
        assert_eq!(s.restore(&before, &after, &all).0, all);
        assert_eq!((get("b.txt"), get("ñandú/nuevo.txt").as_deref()), (None, Some("n\n")));
        // Lo que se escribió después no se pisa.
        put("a.txt", "mío");
        let (done, kept) = s.restore(&after, &before, &all[..1]);
        assert!(done.is_empty() && kept[0].contains("cambió después") && get("a.txt").as_deref() == Some("mío"));
        for bad in ["../fuera", "/etc/hosts", ""] {
            assert!(s.restore(&after, &before, &[bad.into()]).0.is_empty());
        }
        assert!(s.changes("--output=/tmp/x", &after).is_err());
        s.close();
        assert_eq!(Store::open(&env(), data.path(), root.path(), "d").unwrap().take().unwrap().len(), 40);
    }

    #[test]
    fn the_project_git_is_not_touched() {
        let (data, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let git = |args: &[&str]| String::from_utf8(Command::new("git").args(["-c", "user.name=a", "-c", "user.email=a@a"]).args(args).current_dir(root.path()).output().unwrap().stdout).unwrap();
        git(&["init", "-q"]);
        std::fs::write(root.path().join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&["commit", "-qm", "x"]);
        std::fs::write(root.path().join("a"), "2").unwrap();
        let status = git(&["status", "--porcelain"]);
        let index = std::fs::read(root.path().join(".git/index")).unwrap();
        let s = Store::open(&env(), data.path(), root.path(), "c").unwrap();
        let tree = s.take().unwrap();
        assert_eq!(s.read(&tree, "a").unwrap().unwrap().1, b"2");
        assert_eq!(std::fs::read(root.path().join(".git/index")).unwrap(), index);
        assert_eq!(git(&["status", "--porcelain"]), status);
    }

    #[test]
    fn a_diff_shows_the_result_before_it_is_written() {
        let old = "a\nb\nc\nd\n";
        assert_eq!(apply(old, "@@ -2,2 +2,3 @@\n b\n-c\n+C\n+C2\n").as_deref(), Some("a\nb\nC\nC2\nd\n"));
        assert_eq!(apply(old, "@@ -4,0 +5 @@\n+e\n\\ No newline at end of file\n").as_deref(), Some("a\nb\nc\nd\ne"));
        assert_eq!(apply(old, "@@ -1 +1 @@\n-otra\n+x\n"), None);
    }
}
