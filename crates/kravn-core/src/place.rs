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
/// En Windows, la línea es de PowerShell, que es con lo que Codex corre los hooks.
pub fn in_shell(program: &Path) -> String {
    if cfg!(windows) { in_powershell(program) } else { in_sh(program) }
}

fn in_powershell(program: &Path) -> String {
    // PowerShell también cierra con las comillas de imprenta.
    let quoted = |t: &str| format!("'{}'", t.chars().flat_map(|c| std::iter::repeat_n(c, if "'‘’‚‛".contains(c) { 2 } else { 1 })).collect::<String>());
    let path = quoted(&program.to_string_lossy());
    let Some((old, all)) = version_of(program).and_then(|old| Some((old, old.parent()?))) else { return format!("& {path}") };
    let inside = program.strip_prefix(old).unwrap_or(program);
    // Sin interpretar lo que haya en el camino hasta acá: una carpeta puede tener corchetes en el nombre.
    let any = FOLDERS.map(|f| format!("$_.Name.StartsWith('{f}')")).join(" -or ");
    let new = format!(
        "(Get-ChildItem -LiteralPath {} -Directory | Where-Object {{ {any} }} | ForEach-Object {{ Get-Item -LiteralPath (Join-Path $_.FullName {}) -ErrorAction SilentlyContinue }} | Sort-Object LastWriteTime -Descending | Select-Object -First 1).FullName",
        quoted(&all.to_string_lossy()), quoted(&inside.to_string_lossy())
    );
    format!("& $(if (Test-Path -LiteralPath {path}) {{ {path} }} else {{ {new} }})")
}

fn in_sh(program: &Path) -> String {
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

    fn put(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // En Windows no hay un programa chico para copiar: se prueba con uno de comandos.
        std::fs::write(path, if cfg!(windows) { "@echo %~f0 %1\r\n" } else { "#!/bin/sh\necho \"$0 $1\"\n" }).unwrap();
        crate::os::set_executable(path, true).unwrap();
    }

    const NAME: &str = if cfg!(windows) { "kravn-core.cmd" } else { "kravn-core" };

    /// Lo mismo en todas las terminales que haya.
    fn run(line: &str) -> String {
        let shells = if cfg!(windows) { ["powershell", "pwsh", ""] } else { ["/bin/sh", "/bin/bash", "/bin/zsh"] };
        let flags: &[&str] = if cfg!(windows) { &["-NoProfile", "-Command"] } else { &["-c"] };
        let said = |shell: &&str| {
            let out = std::process::Command::new(shell).args(flags).arg(line).output().ok()?;
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        let mut all: Vec<String> = shells.iter().filter(|s| !s.is_empty()).filter_map(said).collect();
        all.dedup();
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    #[test]
    fn follows_the_update_of_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        // Con espacio y comilla, como puede tenerlos la carpeta de una persona.
        let all = crate::os::real(dir.path()).unwrap().join("lo de D'Angelo");
        let [old, new] = ["0.1.2", "0.1.10"].map(|v| all.join(format!("{}{v}", FOLDERS[0])).join("bin").join(NAME));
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
        let [new, old] = FOLDERS.map(|f| crate::os::real(dir.path()).unwrap().join(format!("{f}0.1.3")).join("bin").join(NAME));
        put(&old);
        let line = format!("{} hook", in_shell(&old));
        put(&new);
        std::fs::remove_dir_all(old.ancestors().nth(2).unwrap()).unwrap();
        assert_eq!(now(&old), new);
        assert_eq!(run(&line), format!("{} hook", new.display()));
    }

    #[test]
    fn elsewhere_it_stays_the_same() {
        let app = Path::new("/no/esta/Kravn.app/Contents/Resources/bin/{NAME}");
        assert_eq!(now(app), app);
        assert_eq!(in_sh(app), format!("'{}'", app.display()));
        assert_eq!(in_powershell(Path::new("/lo de D'Angelo/k.exe")), "& '/lo de D''Angelo/k.exe'");
    }
}
