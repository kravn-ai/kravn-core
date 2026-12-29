//! Copia separada del proyecto para una conversación, para que dos no puedan pisarse.
//! Es un *worktree* de git: parte del último commit y tiene su propia rama.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use crate::detect::Env;

#[derive(Debug, Clone)]
pub struct Copy {
    git: PathBuf,
    project: PathBuf,
    pub dir: PathBuf,
    branch: String,
}

impl Copy {
    /// Dónde va la copia de esta conversación, exista o no.
    pub fn of(env: &Env, data: &Path, project: &Path, chat: &str) -> Option<Self> {
        let git = crate::snapshots::git_program(env)?;
        let hash = |t: &str| crate::import::hash(t.as_bytes());
        let name = project.file_name().unwrap_or_default().to_string_lossy();
        Some(Copy { git, project: project.into(), dir: data.join("worktrees").join(format!("{name}-{}", &hash(&project.to_string_lossy())[10..])).join(&hash(chat)[8..]), branch: format!("kravn/{}", &hash(chat)[8..]) })
    }

    pub fn exists(&self) -> bool {
        self.dir.join(".git").exists()
    }

    fn git(&self, dir: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
        use std::io::Write;
        let mut c = Command::new(&self.git);
        for (k, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
            c.env_remove(k);
        }
        let mut child = c.args(args).current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut stdin = child.stdin.take().context("sin entrada")?;
        let input = input.unwrap_or_default().to_vec();
        let feed = std::thread::spawn(move || stdin.write_all(&input));
        let out = child.wait_with_output()?;
        let _ = feed.join();
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

    pub fn create(&self) -> Result<()> {
        if self.exists() {
            return Ok(());
        }
        if self.git(&self.project, &["rev-parse", "--verify", "HEAD"], None).is_err() {
            bail!("Para trabajar en una copia separada, el proyecto tiene que usar git y tener al menos un commit");
        }
        std::fs::create_dir_all(self.dir.parent().context("sin carpeta")?)?;
        self.git(&self.project, &["worktree", "add", "-q", "-B", &self.branch, &self.dir.to_string_lossy(), "HEAD"], None).context("No se pudo crear la copia")?;
        Ok(())
    }

    /// Todo lo que cambió en la copia, con o sin commit.
    fn patch(&self) -> Result<Vec<u8>> {
        self.git(&self.dir, &["add", "-A", "--", ".", ":(exclude).kravn/memory"], None)?;
        let head = String::from_utf8(self.git(&self.project, &["rev-parse", "HEAD"], None)?)?;
        let base = String::from_utf8(self.git(&self.dir, &["merge-base", "HEAD", head.trim()], None)?)?;
        self.git(&self.dir, &["diff", "--cached", "--binary", "--full-index", base.trim()], None)
    }

    /// Lleva los cambios al proyecto y borra la copia. Si algo choca, no cambia nada.
    pub fn bring_back(&self) -> Result<()> {
        let patch = self.patch()?;
        if !patch.is_empty() {
            let apply = |more: &[&str]| self.git(&self.project, &[&["apply", "--whitespace=nowarn"], more].concat(), Some(&patch));
            apply(&["--check"]).context("El proyecto cambió en las mismas partes, así que no llevé nada y la copia sigue intacta")?;
            apply(&[])?;
        }
        self.discard()
    }

    pub fn discard(&self) -> Result<()> {
        self.git(&self.project, &["worktree", "remove", "--force", &self.dir.to_string_lossy()], None)?;
        let _ = self.git(&self.project, &["branch", "-D", &self.branch], None);
        Ok(())
    }

    /// El mismo archivo, dentro de la copia.
    pub fn inside(&self, path: &Path) -> Option<PathBuf> {
        let there = self.dir.join(path.strip_prefix(&self.project).ok()?);
        there.exists().then_some(there)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_come_back_only_when_they_fit() {
        let (data, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let env = Env { home: "/".into(), path: std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect(), ollama_url: String::new() };
        let git = |args: &[&str]| String::from_utf8(Command::new("git").args(["-c", "user.name=a", "-c", "user.email=a@a"]).args(args).current_dir(root.path()).output().unwrap().stdout).unwrap();
        let put = |f: PathBuf, t: &str| std::fs::write(f, t).unwrap();
        let get = |f: &str| std::fs::read_to_string(root.path().join(f)).ok();
        let copy = |c: &str| Copy::of(&env, data.path(), root.path(), c).unwrap();
        assert!(copy("c").create().unwrap_err().to_string().contains("commit"));
        git(&["init", "-q"]);
        put(root.path().join("a"), "1\n2\n3\n4\n5\n6\n7\n8\n");
        git(&["add", "."]);
        git(&["commit", "-qm", "x"]);

        let c = copy("c");
        c.create().unwrap();
        put(c.dir.join("a"), "uno\n2\n3\n4\n5\n6\n7\n8\n");
        put(c.dir.join("nuevo"), "n");
        // El proyecto siguió por otro lado, sin commit.
        put(root.path().join("a"), "1\n2\n3\n4\n5\n6\n7\nocho\n");
        assert_eq!(get("nuevo"), None);
        c.bring_back().unwrap();
        assert_eq!((get("a").as_deref(), get("nuevo").as_deref()), (Some("uno\n2\n3\n4\n5\n6\n7\nocho\n"), Some("n")));
        assert!(!c.exists() && !git(&["branch"]).contains("kravn"));

        let d = copy("d");
        d.create().unwrap();
        put(d.dir.join("a"), "otra\n2\n3\n4\n5\n6\n7\n8\n");
        assert!(d.bring_back().unwrap_err().to_string().contains("intacta"));
        assert!(d.exists() && get("a").unwrap().starts_with("uno"));
        d.discard().unwrap();
        assert!(!d.exists());
    }
}
