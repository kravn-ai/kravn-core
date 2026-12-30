//! Lo que cambia entre macOS, Linux y Windows. El resto del código no pregunta en qué sistema está.

use std::fs::{DirBuilder, OpenOptions};
use std::path::{Path, PathBuf};

pub use channel::{answers, Listener, Stream};

/// La carpeta personal. En Windows, `HOME` la puede poner otra terminal con otro valor.
pub fn home() -> PathBuf {
    let names = if cfg!(windows) { ["USERPROFILE", "HOME"] } else { ["HOME", "USERPROFILE"] };
    names.iter().find_map(std::env::var_os).map(PathBuf::from).unwrap_or_default()
}

/// Dónde guarda Kravn lo suyo, dentro de la carpeta personal.
pub const DATA: &str = if cfg!(target_os = "macos") {
    "Library/Application Support/Kravn Code"
} else if cfg!(windows) {
    "AppData/Local/Kravn Code"
} else {
    ".local/share/kravn-code"
};

/// Terminaciones de un programa, en el orden en que se prefieren.
pub const PROGRAM: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };

/// Los puntos de partida del disco.
pub fn disks() -> Vec<PathBuf> {
    if cfg!(windows) { ('A'..='Z').map(|d| PathBuf::from(format!("{d}:\\"))).filter(|p| p.is_dir()).collect() } else { vec!["/".into()] }
}

/// Una ruta con `/`, como la escriben git y las reglas en cualquier sistema.
pub fn slashes(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.replace('\\', "/") } else { text.into_owned() }
}

/// La ruta verdadera, sin el `\\?\` que agrega Windows y que otros programas no entienden.
pub fn real(path: &Path) -> std::io::Result<PathBuf> {
    let full = path.canonicalize()?;
    if cfg!(windows) {
        let text = full.to_string_lossy();
        if let Some(short) = text.strip_prefix(r"\\?\").filter(|t| t.as_bytes().get(1) == Some(&b':')) {
            return Ok(short.into());
        }
    }
    Ok(full)
}

/// Una carpeta que solo puede abrir el usuario. En Windows ya lo son las que están en su carpeta personal.
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut b = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.recursive(true).create(path)
}

/// Un archivo que solo puede leer el usuario.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// Cambia si un archivo se puede ejecutar. En Windows eso lo dice el nombre.
pub fn set_executable(path: &Path, yes: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bits = path.metadata()?.permissions().mode();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(if yes { bits | 0o111 } else { bits & !0o111 }))?;
    }
    let _ = (path, yes);
    Ok(())
}

/// Que siga aunque se cierre quien lo abrió. En Windows, además, sin una ventana negra: lo que abra tampoco la muestra.
pub fn apart(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(cmd, CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd
}

/// Al soltarlo, termina también lo que abrió el programa. En Windows hace falta: `codex.cmd` abre otro y ese otro, el
/// verdadero, y cerrar el primero deja a los demás trabajando.
#[cfg(windows)]
pub struct Family(#[allow(dead_code)] std::os::windows::io::OwnedHandle);
#[cfg(not(windows))]
pub struct Family;

impl Family {
    #[cfg(not(windows))]
    pub fn of(_: &tokio::process::Child) -> Option<Self> {
        None
    }

    #[cfg(windows)]
    pub fn of(child: &tokio::process::Child) -> Option<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        let process = child.raw_handle()?;
        // SAFETY: `job` es nuevo y pasa a tener dueño antes de usarlo; `limits` vive durante la llamada, con su tamaño.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32);
            (set != 0 && AssignProcessToJobObject(job.as_raw_handle(), process) != 0).then_some(Family(job))
        }
    }
}

/// Un comando escrito para la terminal. En Windows, como Claude Code: con Git Bash y, si no está, con PowerShell.
pub fn shell(command: &str, powershell: bool) -> std::process::Command {
    let bash = if cfg!(windows) { git_bash().filter(|_| !powershell) } else { Some("/bin/sh".into()) };
    let (program, args): (PathBuf, &[&str]) = match bash {
        Some(b) => (b, &["-c"]),
        None => ("powershell.exe".into(), &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command"]),
    };
    let mut c = std::process::Command::new(program);
    c.args(args).arg(command);
    c
}

/// El `bash.exe` de System32 es el de WSL, que es otro sistema: no sirve.
fn git_bash() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let chosen = var("CLAUDE_CODE_GIT_BASH_PATH");
    let installed = ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(|k| var(k)).map(|d| d.join("Git"));
    let own = var("LOCALAPPDATA").map(|d| d.join("Programs/Git"));
    // `git.exe` está en `cmd` o en `bin`, al lado de los demás.
    let near = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| d.join("git.exe").is_file()).filter_map(|d| Some(d.parent()?.to_path_buf())).collect::<Vec<_>>()).unwrap_or_default();
    chosen.into_iter().chain(installed.chain(own).chain(near).map(|d| d.join("bin/bash.exe"))).find(|p| p.is_file())
}

/// Abre una dirección en el navegador del usuario.
pub fn browse(url: &str) -> tokio::process::Command {
    let (program, first): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(windows) {
        // `start` interpretaría los `&` de la dirección.
        ("rundll32.exe", &["url.dll,FileProtocolHandler"])
    } else {
        ("xdg-open", &[])
    };
    let mut c = tokio::process::Command::new(program);
    c.args(first).arg(url);
    c
}

/// Un canal que solo puede abrir el usuario, con la ruta de un archivo como nombre.
#[cfg(unix)]
mod channel {
    use std::io::Result;
    use std::path::Path;

    use tokio::net::{unix, UnixListener, UnixStream};

    pub struct Listener(UnixListener);

    impl Listener {
        pub fn bind(path: &Path) -> Result<Self> {
            use std::os::unix::fs::PermissionsExt;
            let l = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener(l))
        }

        pub async fn accept(&self) -> Result<Stream> {
            Ok(Stream(self.0.accept().await?.0))
        }
    }

    pub struct Stream(UnixStream);

    impl Stream {
        pub async fn connect(path: impl AsRef<Path>) -> Result<Self> {
            Ok(Stream(UnixStream::connect(path).await?))
        }

        pub fn into_split(self) -> (unix::OwnedReadHalf, unix::OwnedWriteHalf) {
            self.0.into_split()
        }
    }

    /// Si hay alguien del otro lado. Un cierre brusco deja el archivo.
    pub fn answers(path: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }
}

/// En Windows es una tubería con nombre. El nombre es al azar y está escrito en el archivo, así que solo lo conoce
/// quien puede leerlo; además, la tubería no deja entrar a otro usuario.
#[cfg(windows)]
mod channel {
    use std::ffi::c_void;
    use std::hash::{BuildHasher, Hasher};
    use std::io::{Error, ErrorKind, Result};
    use std::path::Path;
    use std::time::Duration;

    use tokio::io::{ReadHalf, WriteHalf};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
    use tokio::sync::Mutex;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_PIPE_BUSY};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

    /// Todo para el dueño y para el sistema, y nada para los demás.
    const ONLY_ME: &str = "D:P(A;;GA;;;OW)(A;;GA;;;SY)";

    pub struct Listener {
        name: String,
        /// La punta que espera al próximo.
        next: Mutex<NamedPipeServer>,
    }

    fn open(name: &str, first: bool) -> Result<NamedPipeServer> {
        let text: Vec<u16> = ONLY_ME.encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `text` termina en cero, `descriptor` es una salida válida, y se libera después de usarlo.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) == 0 {
                return Err(Error::last_os_error());
            }
            let mut only_me = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
            let made = ServerOptions::new().first_pipe_instance(first).reject_remote_clients(true).create_with_security_attributes_raw(name, (&raw mut only_me).cast::<c_void>());
            LocalFree(descriptor);
            made
        }
    }

    impl Listener {
        pub fn bind(path: &Path) -> Result<Self> {
            let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
            let name = format!(r"\\.\pipe\kravn-{:016x}{:016x}", random(), random());
            let next = Mutex::new(open(&name, true)?);
            std::fs::write(path, &name)?;
            Ok(Listener { name, next })
        }

        /// Se puede cortar la espera sin perder a nadie.
        pub async fn accept(&self) -> Result<Stream> {
            let mut next = self.next.lock().await;
            loop {
                let came = next.connect().await;
                let ready = std::mem::replace(&mut *next, open(&self.name, false)?);
                // Si se fue antes de que lo atendieran, se espera al siguiente.
                if came.is_ok() {
                    return Ok(Stream::Server(ready));
                }
            }
        }
    }

    pub enum Stream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    fn name(path: &Path) -> Result<String> {
        let name = std::fs::read_to_string(path)?;
        // El archivo solo puede llevar a un canal de Kravn.
        if name.starts_with(r"\\.\pipe\kravn-") { Ok(name) } else { Err(ErrorKind::InvalidData.into()) }
    }

    fn busy(e: &Error) -> bool {
        e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
    }

    impl Stream {
        pub async fn connect(path: impl AsRef<Path>) -> Result<Self> {
            let name = name(path.as_ref())?;
            // Entre que entra uno y se abre la punta para el siguiente, contesta que está ocupado.
            for _ in 0..200 {
                match ClientOptions::new().open(&name) {
                    Err(e) if busy(&e) => tokio::time::sleep(Duration::from_millis(10)).await,
                    r => return r.map(Stream::Client),
                }
            }
            Err(ErrorKind::TimedOut.into())
        }

        pub fn into_split(self) -> (ReadHalf<Self>, WriteHalf<Self>) {
            tokio::io::split(self)
        }
    }

    macro_rules! each {
        ($me:expr, $s:ident => $do:expr) => {
            match $me.get_mut() {
                Stream::Server($s) => $do,
                Stream::Client($s) => $do,
            }
        };
    }

    use std::pin::Pin;
    use std::task::{Context, Poll};

    impl tokio::io::AsyncRead for Stream {
        fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> Poll<Result<()>> {
            each!(self, s => Pin::new(s).poll_read(cx, buf))
        }
    }

    impl tokio::io::AsyncWrite for Stream {
        fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<Result<usize>> {
            each!(self, s => Pin::new(s).poll_write(cx, buf))
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
            each!(self, s => Pin::new(s).poll_flush(cx))
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
            each!(self, s => Pin::new(s).poll_shutdown(cx))
        }
    }

    /// Si hay alguien del otro lado. Un cierre brusco deja el archivo.
    pub fn answers(path: &Path) -> bool {
        let Ok(name) = name(path) else { return false };
        std::fs::OpenOptions::new().read(true).write(true).open(name).map_or_else(|e| busy(&e), |_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn a_channel_carries_lines_both_ways_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        assert!(!answers(&path));
        let listener = Listener::bind(&path).unwrap();
        // Quien pregunta si hay alguien se va enseguida: no puede dejar afuera a los demás.
        assert!(answers(&path));
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let (read, mut write) = listener.accept().await.unwrap().into_split();
                let Ok(Some(line)) = BufReader::new(read).lines().next_line().await else { continue };
                write.write_all(format!("oí {line}\n").as_bytes()).await.unwrap();
            }
        });
        for n in 0..3 {
            let (read, mut write) = Stream::connect(&path).await.unwrap().into_split();
            write.write_all(format!("hola {n}\n").as_bytes()).await.unwrap();
            let mut lines = BufReader::new(read).lines();
            assert_eq!(lines.next_line().await.unwrap().unwrap(), format!("oí hola {n}"));
            // Del otro lado cerraron: se termina, no queda esperando.
            assert!(!matches!(tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line()).await.unwrap(), Ok(Some(_))));
        }
        server.await.unwrap();
        // Un programa que otra prueba está abriendo puede tenerlo un instante más.
        for _ in 0..100 {
            if !answers(&path) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("sigue abierto");
    }

    #[test]
    fn a_shell_line_runs_as_written() {
        let out = shell("echo \"uno dos\" && exit 3", false).output().unwrap();
        assert_eq!((String::from_utf8_lossy(&out.stdout).trim(), out.status.code()), ("uno dos", Some(3)));
    }

    #[test]
    fn a_real_path_can_be_given_to_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = real(dir.path()).unwrap();
        assert!(path.is_dir() && !path.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(slashes(Path::new("a").join("b").as_path()), "a/b");
        assert!(disks().iter().any(|d| path.starts_with(d)));
    }
}
