//! Dónde está lo que viene con Kravn después de una actualización.
//!
//! El editor instala cada versión en una carpeta nueva y más tarde borra la anterior, pero una conversación
//! abierta sigue con el programa viejo: lo que busque en su carpeta tiene que encontrarlo en la nueva.

use std::path::{Path, PathBuf};

/// El nombre actual primero. El anterior queda para pasar de la extensión vieja a la nueva.
const FOLDERS: [&str; 2] = ["kravn.kravn-code-", "addlayer.kravn-code-"];

fn ours(name: &std::ffi::OsStr) -> bool {
    FOLDERS.iter().any(|f| name.to_string_lossy().starts_with(f))
}

/// La carpeta de la versión del editor en la que está `path`, si está en una.
fn version_of(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.file_name().is_some_and(ours))
}

/// `path`, o el mismo archivo en la versión más nueva si esa carpeta ya no está.
pub fn now(path: &Path) -> PathBuf {
    let newer = || {
        let old = version_of(path)?;
        let inside = path.strip_prefix(old).ok()?;
        let all = std::fs::read_dir(old.parent()?).ok()?.flatten().filter(|e| ours(&e.file_name()));
        all.map(|e| e.path().join(inside)).filter(|p| p.is_file()).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    };
    if path.exists() { path.into() } else { newer().unwrap_or_else(|| path.into()) }
}

/// Este programa.
pub fn program() -> std::io::Result<PathBuf> {
    Ok(now(&std::env::current_exe()?))
}

/// `program` para una línea de shell que se guarda y se usa más tarde, cuando la carpeta pudo haber cambiado.
pub fn in_shell(program: &Path) -> String {
    let quoted = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', r"'\''"));
    let path = quoted(program);
    let Some((old, all)) = version_of(program).and_then(|old| Some((old, old.parent()?))) else { return path };
    let inside = quoted(program.strip_prefix(old).unwrap_or(program));
    // Cada nombre por separado: zsh corta el comando entero si uno de los patrones no encuentra nada.
    let any = FOLDERS.map(|f| format!("(ls -t {}/{f}*/{inside}) 2>/dev/null", quoted(all))).join("; ");
    format!(r#""$(p={path}; [ -x "$p" ] || p=$({{ {any}; }} | head -n 1); printf %s "$p")""#)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn put(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\necho \"$0 $1\"\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run(line: &str) -> String {
        let [sh, bash, zsh] = ["/bin/sh", "/bin/bash", "/bin/zsh"].map(|shell| {
            let out = std::process::Command::new(shell).args(["-c", line]).output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        });
        assert_eq!((&sh, &sh), (&bash, &zsh));
        sh
    }

    #[test]
    fn follows_the_update_of_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        // Con espacio y comilla, como puede tenerlos la carpeta de una persona.
        let all = dir.path().join("lo de D'Angelo");
        let [old, new] = ["0.1.2", "0.1.10"].map(|v| all.join(format!("{}{v}/bin/kravn-core", FOLDERS[0])));
        put(&old);
        let line = format!("{} hook", in_shell(&old));
        assert_eq!(now(&old), old);
        assert_eq!(run(&line), format!("{} hook", old.display()));
        put(&new);
        assert_eq!(now(&old), old, "mientras esté, se queda con la suya");
        std::fs::remove_dir_all(old.ancestors().nth(2).unwrap()).unwrap();
        assert_eq!(now(&old), new);
        assert_eq!(run(&line), format!("{} hook", new.display()));
    }

    #[test]
    fn follows_the_new_name_of_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        let [new, old] = FOLDERS.map(|f| dir.path().join(format!("{f}0.1.3/bin/kravn-core")));
        put(&old);
        let line = format!("{} hook", in_shell(&old));
        put(&new);
        std::fs::remove_dir_all(old.ancestors().nth(2).unwrap()).unwrap();
        assert_eq!(now(&old), new);
        assert_eq!(run(&line), format!("{} hook", new.display()));
    }

    #[test]
    fn elsewhere_it_stays_the_same() {
        let app = Path::new("/no/esta/Kravn.app/Contents/Resources/bin/kravn-core");
        assert_eq!(now(app), app);
        assert_eq!(in_shell(app), format!("'{}'", app.display()));
    }
}
