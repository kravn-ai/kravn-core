//! Programas simulados para las pruebas, en cualquier sistema.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// El nombre de un programa en este sistema, para uno que no se llega a abrir.
pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Un programa `name` que corre `code`, en Python.
pub fn program(dir: &Path, name: &str, code: &str) -> PathBuf {
    let script = dir.join(format!("{name}.py"));
    std::fs::write(&script, code).unwrap();
    launcher(dir, name, &script, "", None)
}

/// `tests/fake.py` haciendo de `kind`: anota en `log` lo que recibe.
pub fn fake(dir: &Path, name: &str, kind: &str, log: &Path) -> PathBuf {
    launcher(dir, name, &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake.py"), kind, Some(log))
}

fn launcher(dir: &Path, name: &str, script: &Path, first: &str, log: Option<&Path>) -> PathBuf {
    let (script, log) = (script.display(), log.map(|l| l.display().to_string()).unwrap_or_default());
    let (file, text) = if cfg!(windows) {
        (format!("{name}.cmd"), format!("@set \"FAKE_LOG={log}\"\r\n@python -I -X utf8 \"{script}\" {first} %*\r\n"))
    } else {
        (name.into(), format!("#!/bin/sh\nFAKE_LOG='{log}' exec python3 -I -X utf8 '{script}' {first} \"$@\"\n"))
    };
    let path = dir.join(file);
    if cfg!(windows) {
        std::fs::write(&path, text).unwrap();
    } else {
        // Lo escribe otro proceso: Linux no abre un programa que alguien tenga abierto para escribir, y uno que otra
        // prueba esté empezando se lleva por un instante los archivos abiertos de este.
        let made = std::process::Command::new("/bin/sh").args(["-c", r#"printf %s "$1" > "$0" && chmod 755 "$0""#]).arg(&path).arg(text).status();
        assert!(made.unwrap().success());
    }
    path
}
