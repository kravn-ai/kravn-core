//! Workflows: un guion de JavaScript que reparte un trabajo entre varios agentes. El orden lo decide el
//! programa y no el modelo, así que también le sirve a uno chico. Mismo formato que Claude Code.
//!
//! El guion corre en un motor propio, sin archivos, red ni programas: solo puede llamar a lo que define
//! `workflow.js`. Acá no se lanza ningún agente: `Run` los pide y `host.rs` los corre.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context as _, Result};
use rquickjs::{CatchResultExt, Context, Ctx, Function, Object, Runtime, Value as Js};
use serde_json::Value;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Agentes por workflow: los que escribe el modelo en el momento y los que ya vienen hechos.
pub const WRITTEN: usize = 50;
pub const SAVED: usize = 500;
/// Ni pidiéndolo se pasa de acá.
pub const MOST: usize = 1000;
/// A la vez. Los modelos locales comparten la máquina.
pub const AT_ONCE: usize = 4;
pub const LOCAL_AT_ONCE: usize = 1;

const MEMORY: usize = 256 << 20;
const STACK: usize = 1 << 20;
/// Sin esperar a ningún agente. Pasado esto, no termina nunca.
const LONGEST: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });
const LARGEST: usize = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub name: String,
    pub description: String,
    pub phases: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct Script {
    pub meta: Meta,
    /// Listo para el motor, con las mismas líneas que el original.
    code: String,
}

/// Lo que pide el guion.
#[derive(Debug)]
pub enum Ask {
    Agent { id: u32, prompt: String, opts: Value },
    Phase(String),
    Log(String),
    /// Pidió un agente después de llegar al límite.
    Over,
}

pub enum Reply {
    /// `null` si el agente falló.
    Done(u32, Value),
    /// Un error del guion, como nombrar un agente que no existe: corta todo.
    Fatal(String),
}

pub struct Run {
    pub asks: UnboundedReceiver<Ask>,
    pub replies: mpsc::Sender<Reply>,
    pub result: tokio::sync::oneshot::Receiver<Result<Value>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Script {
    /// Lo revisa entero sin correrlo: un error de escritura aparece antes de pedir permiso.
    pub fn parse(text: &str) -> Result<Self> {
        const EXAMPLE: &str = "Tiene que empezar con `export const meta = { name: '…', description: '…', phases: [{ title: '…' }] }`";
        if text.len() > LARGEST {
            bail!("El guion es demasiado largo");
        }
        let text = unfence(text);
        let (before, rest) = text.split_once("export const meta").context(EXAMPLE)?;
        let open = rest.find('{').filter(|i| rest[..*i].trim() == "=").context(EXAMPLE)?;
        let end = open + literal(&rest[open..]).context("Falta cerrar la llave de `meta`")?;
        let engine = Engine::new(Arc::default())?;
        let meta = engine
            .eval_text(&format!("JSON.stringify(({}))", &rest[open..end]))
            .context("`meta` tiene que ser un objeto con textos fijos, sin variables ni llamadas")?;
        let meta: Value = serde_json::from_str(&meta)?;
        let field = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().trim().to_string();
        let meta = Meta {
            name: field(&meta, "name"),
            description: field(&meta, "description"),
            phases: meta["phases"].as_array().into_iter().flatten().map(|p| (field(p, "title"), field(p, "detail"))).filter(|p| !p.0.is_empty()).collect(),
        };
        if meta.name.is_empty() || meta.description.is_empty() {
            bail!("A `meta` le falta `name` o `description`");
        }
        // Mejor antes del permiso que en el medio.
        if regex::Regex::new(r"(?:await\s+import|=\s*require)\s*\(").unwrap().is_match(rest) {
            bail!("El guion no puede cargar módulos ni leer archivos: eso lo hacen los agentes. Pasales las rutas en el pedido");
        }
        let code = format!("(async () => {{{before}const meta{rest}\n}})");
        engine.check(&code)?;
        Ok(Script { meta, code })
    }

    /// Empieza a correr en su propio hilo. `args`: lo que recibe el guion con ese nombre.
    pub fn run(&self, args: Option<&Value>, max: usize) -> Run {
        let (ask, asks) = unbounded_channel();
        let (replies, inbox) = mpsc::channel();
        let (done, result) = tokio::sync::oneshot::channel();
        let stop: Arc<AtomicBool> = Arc::default();
        let (code, args, flag) = (self.code.clone(), args.map(Value::to_string), stop.clone());
        let spawned = std::thread::Builder::new().name("workflow".into()).stack_size(4 * STACK).spawn(move || {
            let _ = done.send(Engine::new(flag).and_then(|e| e.play(&code, args, max, ask, inbox)));
        });
        if let Err(e) = spawned {
            eprintln!("workflow: {e}");
        }
        Run { asks, replies, result, stop }
    }

    /// Modelos y agentes que nombra el guion, para decirlos en el permiso.
    pub fn names(&self, option: &str) -> BTreeSet<String> {
        let re = regex::Regex::new(&format!(r#"\b{option}['"]?\s*:\s*(?:'([^'\n]+)'|"([^"\n]+)"|`([^`$\n]+)`)"#)).unwrap();
        re.captures_iter(&self.code).filter_map(|c| (1..4).find_map(|i| c.get(i)).map(|m| m.as_str().to_string())).collect()
    }
}

/// Un modelo puede mandar el guion dentro de un bloque de Markdown.
fn unfence(text: &str) -> &str {
    let t = text.trim();
    let inside = t.strip_prefix("```").and_then(|t| t.strip_suffix("```")).and_then(|t| t.split_once('\n'));
    inside.map_or(text, |(_, body)| body)
}

/// Dónde termina el objeto que empieza en la primera letra, sin contar llaves en textos ni comentarios.
fn literal(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    let (mut depth, mut i) = (0, 0);
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'/' if b.get(i + 1) == Some(&b'/') => i += text[i..].find('\n')?,
            b'/' if b.get(i + 1) == Some(&b'*') => i += text[i..].find("*/")? + 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

struct Engine {
    runtime: Runtime,
    context: Context,
    stop: Arc<AtomicBool>,
    /// Desde cuándo corre sin soltar.
    since: Arc<Mutex<Instant>>,
    slow: Arc<AtomicBool>,
}

impl Engine {
    fn new(stop: Arc<AtomicBool>) -> Result<Self> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(STACK);
        let since = Arc::new(Mutex::new(Instant::now()));
        let slow: Arc<AtomicBool> = Arc::default();
        let (halt, from, late) = (stop.clone(), since.clone(), slow.clone());
        runtime.set_interrupt_handler(Some(Box::new(move || {
            if from.lock().unwrap().elapsed() > LONGEST {
                late.store(true, Ordering::Relaxed);
            }
            halt.load(Ordering::Relaxed) || late.load(Ordering::Relaxed)
        })));
        let context = Context::full(&runtime)?;
        Ok(Engine { runtime, context, stop, since, slow })
    }

    /// Cada vez que entra al guion: vuelve a contar el tiempo.
    fn enter<T>(&self, f: impl FnOnce(&Ctx) -> Result<T>) -> Result<T> {
        *self.since.lock().unwrap() = Instant::now();
        self.context.with(|c| f(&c))
    }

    fn eval_text(&self, code: &str) -> Result<String> {
        self.enter(|c| c.eval::<Option<String>, _>(code).catch(c).map_err(|e| anyhow!("{e}"))?.context("está vacío"))
    }

    fn check(&self, code: &str) -> Result<()> {
        self.enter(|c| c.eval::<Js, _>(code).catch(c).map(drop).map_err(|e| anyhow!("El guion tiene un error de escritura: {}", tidy(&e.to_string()))))
    }

    /// `Err` si hay que cortar.
    fn alive(&self, fatal: &RefCell<Option<String>>) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            bail!("Lo detuvo el usuario");
        }
        if self.slow.load(Ordering::Relaxed) {
            bail!("El guion se detuvo: corrió {} segundos seguidos sin esperar a ningún agente", LONGEST.as_secs());
        }
        fatal.borrow_mut().take().map_or(Ok(()), |e| Err(anyhow!(e)))
    }

    fn play(&self, code: &str, args: Option<String>, max: usize, ask: UnboundedSender<Ask>, inbox: mpsc::Receiver<Reply>) -> Result<Value> {
        let end: Rc<RefCell<Option<(bool, String)>>> = Rc::default();
        let fatal: Rc<RefCell<Option<String>>> = Rc::default();
        let timers: Rc<RefCell<Vec<(Instant, u32)>>> = Rc::default();
        let working = Rc::new(RefCell::new(0usize));
        let inner = self.enter(|c| {
            let g = c.globals();
            let (to, n) = (ask.clone(), working.clone());
            g.set("__agent", Function::new(c.clone(), move |id: u32, prompt: String, opts: String| {
                *n.borrow_mut() += 1;
                let _ = to.send(Ask::Agent { id, prompt, opts: serde_json::from_str(&opts).unwrap_or_default() });
            })?)?;
            let to = ask.clone();
            g.set("__say", Function::new(c.clone(), move |kind: String, text: String| {
                let _ = to.send(match kind.as_str() {
                    "phase" => Ask::Phase(text),
                    "over" => Ask::Over,
                    _ => Ask::Log(text),
                });
            })?)?;
            let t = timers.clone();
            g.set("__sleep", Function::new(c.clone(), move |id: u32, ms: f64| t.borrow_mut().push((Instant::now() + Duration::from_millis(ms.min(3.6e6) as u64), id)))?)?;
            let f = fatal.clone();
            g.set("__fatal", Function::new(c.clone(), move |why: String| {
                f.borrow_mut().get_or_insert(why);
            })?)?;
            g.set("__max", max as u32)?;
            let inner: Object = c.eval(include_str!("workflow.js")).catch(c).map_err(|e| anyhow!("{e}"))?;
            let main: Function = c.eval(code).catch(c).map_err(|e| anyhow!("{}", tidy(&e.to_string())))?;
            let e = end.clone();
            let done = Function::new(c.clone(), move |ok: bool, text: String| *e.borrow_mut() = Some((ok, text)))?;
            inner.get::<_, Function>("start")?.call::<_, ()>((main, args, done)).catch(c).map_err(|e| anyhow!("{e}"))?;
            Ok(rquickjs::Persistent::save(c, inner))
        });
        let inner = match inner {
            Ok(i) => i,
            Err(e) => return self.alive(&fatal).and(Err(e)),
        };
        let call = |name: &str, args: (u32, bool, String)| {
            self.enter(|c| {
                let f: Function = inner.clone().restore(c)?.get(name)?;
                f.call::<_, ()>(args).catch(c).map_err(|e| anyhow!("{e}"))
            })
        };
        loop {
            while self.runtime.is_job_pending() {
                // Para en cada error. El de una promesa ya le llega al guion.
                let _ = self.enter(|c| Ok(c.drain_jobs()));
                self.alive(&fatal)?;
            }
            self.alive(&fatal)?;
            // Los agentes que lanzó sin esperar también terminan: son parte del trabajo que pidió.
            let over = end.borrow().as_ref().is_some_and(|(ok, _)| !ok || *working.borrow() == 0);
            if let Some((ok, text)) = end.borrow_mut().take_if(|_| over) {
                return if ok { Ok(serde_json::from_str(&text)?) } else { Err(anyhow!("El guion falló: {}", tidy(&text))) };
            }
            let next = timers.borrow().iter().min().copied();
            if let Some((_, id)) = next.filter(|(at, _)| *at <= Instant::now()) {
                timers.borrow_mut().retain(|t| t.1 != id);
                call("wake", (id, true, String::new()))?;
                continue;
            }
            if next.is_none() && *working.borrow() == 0 {
                bail!("El guion quedó esperando algo que no va a llegar. Revisá que cada promesa termine");
            }
            // De a poco, para notar si lo detuvieron.
            let wait = next.map_or(Duration::MAX, |(at, _)| at.saturating_duration_since(Instant::now())).min(Duration::from_millis(200));
            match inbox.recv_timeout(wait) {
                Ok(Reply::Done(id, v)) => {
                    *working.borrow_mut() -= 1;
                    call("settle", (id, true, v.to_string()))?;
                }
                Ok(Reply::Fatal(why)) => bail!(why),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Lo detuvo el usuario"),
            }
        }
    }
}

/// Sin las líneas del motor, que no le dicen nada a quien escribió el guion.
fn tidy(error: &str) -> String {
    error.lines().map(str::trim_end).filter(|l| !l.is_empty() && !l.contains("(native)")).take(6).collect::<Vec<_>>().join("\n")
}

/// Los guardados: los del proyecto, los del usuario y, con el nombre del complemento adelante, los suyos.
pub fn find(home: &Path, cwd: &Path, name: &str) -> Result<PathBuf> {
    if let Some((plugin, own)) = name.split_once(':') {
        let dir = crate::skills::plugin(home, plugin).with_context(|| format!("No está el complemento `{plugin}`"))?;
        return named(&dir.join("workflows"), own).with_context(|| format!("El complemento `{plugin}` no tiene el workflow `{own}`"));
    }
    folders(home, cwd).iter().find_map(|d| named(d, name)).with_context(|| {
        let all: Vec<_> = list(home, cwd).into_iter().map(|m| m.name).collect();
        format!("No hay un workflow guardado con el nombre `{name}`. {}", if all.is_empty() { "No hay ninguno: mandá el guion en `script`".into() } else { format!("Hay: {}", all.join(", ")) })
    })
}

fn folders(home: &Path, cwd: &Path) -> Vec<PathBuf> {
    crate::skills::roots(home, cwd).iter().flat_map(|r| [r.join(".kravn/workflows"), r.join(".claude/workflows")]).collect()
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    crate::skills::entries(dir).into_iter().filter(|p| p.extension().is_some_and(|e| e == "js" || e == "mjs"))
}

fn meta(path: &Path) -> Option<Meta> {
    Some(Script::parse(&std::fs::read_to_string(path).ok()?).ok()?.meta)
}

fn named(dir: &Path, name: &str) -> Option<PathBuf> {
    files(dir).find(|p| p.file_stem().is_some_and(|s| s == name)).or_else(|| files(dir).find(|p| meta(p).is_some_and(|m| m.name == name)))
}

/// Sin los de los complementos: esos los llama su propia skill.
pub fn list(home: &Path, cwd: &Path) -> Vec<Meta> {
    let mut seen = BTreeSet::new();
    folders(home, cwd).iter().flat_map(|d| files(d)).filter_map(|p| meta(&p)).filter(|m| seen.insert(m.name.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEAD: &str = "export const meta = { name: 'x', description: 'd' }\n";

    fn script(body: &str) -> Script {
        Script::parse(&format!("{HEAD}{body}")).unwrap()
    }

    /// Contesta cada agente con lo que devuelva `f`, en el orden en que los pide.
    async fn play(body: &str, args: Option<Value>, max: usize, f: impl Fn(&str, &Value) -> Value) -> (Result<Value>, Vec<String>) {
        let mut run = script(body).run(args.as_ref(), max);
        let mut seen = vec![];
        while let Some(ask) = run.asks.recv().await {
            match ask {
                Ask::Agent { id, prompt, opts } => {
                    seen.push(format!("{prompt}@{}", opts["phase"].as_str().unwrap_or("-")));
                    let _ = run.replies.send(Reply::Done(id, f(&prompt, &opts)));
                }
                Ask::Phase(t) => seen.push(format!("# {t}")),
                Ask::Log(t) => seen.push(format!("> {t}")),
                Ask::Over => seen.push("límite".into()),
            }
        }
        ((&mut run.result).await.unwrap(), seen)
    }

    fn echo(p: &str, _: &Value) -> Value {
        json!(p.to_uppercase())
    }

    #[test]
    fn reads_meta_before_running_anything() {
        let text = "// nota\nexport const meta = {\n name: 'scan', // una } suelta\n description: 'Revisa {todo} y \\'más\\'',\n phases: [{ title: 'Uno', detail: \"a\" }, { title: 'Dos' }],\n}\nreturn 1";
        let s = Script::parse(text).unwrap();
        assert_eq!(s.meta, Meta { name: "scan".into(), description: "Revisa {todo} y 'más'".into(), phases: vec![("Uno".into(), "a".into()), ("Dos".into(), String::new())] });
        assert!(Script::parse(&format!("```js\n{text}\n```")).is_ok());
        for (bad, why) in [
            ("return 1", "Tiene que empezar"),
            ("export const meta = { name: 'x' }", "le falta"),
            ("export const meta = { name: agent('x'), description: 'd' }", "textos fijos"),
            ("export const meta = { name: 'x', description: 'd'", "Falta cerrar"),
            ("export const meta = { name: 'x', description: 'd' }\nconst a: string = 1", "error de escritura"),
            ("export const meta = { name: 'x', description: 'd' }\nconst fs = await import('fs')", "cargar módulos"),
            ("export const meta = { name: 'x', description: 'd' }\nconst fs = require('fs')", "cargar módulos"),
        ] {
            let e = format!("{:#}", Script::parse(bad).unwrap_err());
            assert!(e.contains(why), "{e}");
        }
    }

    #[tokio::test]
    async fn agents_run_in_order_in_parallel_and_by_stages() {
        let (r, seen) = play("phase('A'); const a = await agent('uno'); log('van', a); const b = await agent(a + '2', {phase: 'B'}); return {a, b, n: args.n}", Some(json!({"n": 3})), 9, echo).await;
        assert_eq!(r.unwrap(), json!({"a": "UNO", "b": "UNO2", "n": 3}));
        assert_eq!(seen, ["# A", "uno@A", "> van UNO", "UNO2@B"]);

        let body = "return await parallel([() => agent('a'), () => { throw new Error('mal') }, async () => (await agent('b')) + '!', () => agent('nada')])";
        let (r, seen) = play(body, None, 9, |p, o| if p == "nada" { Value::Null } else { echo(p, o) }).await;
        assert_eq!(r.unwrap(), json!(["A", null, "B!", null]));
        assert!(seen.contains(&"> parallel 2: mal".into()), "{seen:?}");

        let body = "return await pipeline(['x', 'y', 'z'], (v, item, i) => agent(v + i), (v, item, i) => { if (item === 'y') throw new Error('no'); return v + item + i })";
        assert_eq!(play(body, None, 9, echo).await.0.unwrap(), json!(["X0x0", null, "Z2z2"]));
    }

    #[tokio::test]
    async fn stages_do_not_wait_for_each_other() {
        let mut run = script("return await pipeline(['lento', 'rapido'], v => agent(v), v => agent(v + ' 2'))").run(None, 9);
        let mut slow = 0;
        for _ in 0..2 {
            let Some(Ask::Agent { id, prompt, .. }) = run.asks.recv().await else { panic!() };
            if prompt == "lento" { slow = id } else { run.replies.send(Reply::Done(id, json!("rapido"))).unwrap() }
        }
        let Some(Ask::Agent { id, prompt, .. }) = run.asks.recv().await else { panic!() };
        assert_eq!(prompt, "rapido 2");
        run.replies.send(Reply::Done(id, json!(1))).unwrap();
        run.replies.send(Reply::Done(slow, json!("lento"))).unwrap();
        let Some(Ask::Agent { id, .. }) = run.asks.recv().await else { panic!() };
        run.replies.send(Reply::Done(id, json!(2))).unwrap();
        assert_eq!((&mut run.result).await.unwrap().unwrap(), json!([2, 1]));
    }

    #[tokio::test]
    async fn the_agent_limit_is_an_error_the_script_can_handle() {
        let body = "const all = await parallel([1, 2, 3].map(n => () => agent('n' + n))); try { await agent('otro') } catch (e) { return [all, e.message] }";
        let (r, seen) = play(body, None, 2, echo).await;
        assert_eq!(r.unwrap(), json!([["N1", "N2", null], "Workflow agent() call cap reached (2)"]));
        assert_eq!(seen.iter().filter(|s| s.ends_with("@-")).count(), 2);
    }

    #[tokio::test]
    async fn a_script_that_never_ends_is_stopped() {
        for (body, why) in [
            ("while (true) {}", "segundos seguidos"),
            ("await agent('a'); for (;;) {}", "segundos seguidos"),
            ("const f = () => Promise.resolve().then(f); f(); while (true) await null", "segundos seguidos"),
            ("await new Promise(() => {})", "no va a llegar"),
            ("const a = []; while (true) a.push(new Array(1e6).fill('x'))", ""),
        ] {
            let r = tokio::time::timeout(Duration::from_secs(20), play(body, None, 9, echo)).await.unwrap_or_else(|_| panic!("no terminó: {body}"));
            let e = format!("{:#}", r.0.unwrap_err());
            assert!(e.contains(why), "{body}: {e}");
        }
    }

    #[tokio::test]
    async fn it_can_be_stopped_while_it_waits() {
        let mut run = script("await agent('a')").run(None, 9);
        run.asks.recv().await.unwrap();
        run.stop.store(true, Ordering::Relaxed);
        let r = tokio::time::timeout(Duration::from_secs(5), &mut run.result).await.unwrap().unwrap();
        assert!(r.unwrap_err().to_string().contains("Lo detuvo"));
    }

    #[tokio::test]
    async fn a_forgotten_await_does_not_lose_the_work() {
        let (r, seen) = play("agent('suelto'); const a = parallel(() => agent('x'), () => agent('y')); return { a, list: [agent('z'), 1], n: null }", None, 9, echo).await;
        assert_eq!(r.unwrap(), json!({"a": ["X", "Y"], "list": ["Z", 1], "n": null}));
        assert_eq!(seen.len(), 4);
        let (r, _) = play("return await pipeline(parallel([() => agent('x')]), v => agent(v + '2'))", None, 9, echo).await;
        assert_eq!(r.unwrap(), json!(["X2"]));
        let e = format!("{:#}", play("const a = agent('x'); return a.map(v => v)", None, 9, echo).await.0.unwrap_err());
        assert!(e.contains("¿Falta un `await`?"), "{e}");
        let e = format!("{:#}", play("return await parallel('x')", None, 9, echo).await.0.unwrap_err());
        assert!(e.contains("parallel(files.map(f => () => agent("), "{e}");
    }

    #[tokio::test]
    async fn there_are_no_files_network_or_programs() {
        let names = "['require', 'process', 'fetch', 'XMLHttpRequest', 'WebSocket', 'Deno', 'Bun', 'std', 'os', '__agent', '__fatal'].filter(n => typeof globalThis[n] !== 'undefined')";
        assert_eq!(play(&format!("return {names}"), None, 9, echo).await.0.unwrap(), json!([]));
        for module in ["fs", "node:fs", "/etc/hosts", "std", "os"] {
            let r = play(&format!("try {{ const m = import('{module}'); await m; return 'entró' }} catch (e) {{ return 'no' }}"), None, 9, echo).await.0;
            assert_ne!(r.ok(), Some(json!("entró")), "{module}");
        }
    }

    #[tokio::test]
    async fn mistakes_are_told_even_inside_parallel() {
        for (body, why) in [
            ("return await parallel([() => agent('a', {isolation: 'worktree'})])", "`isolation`"),
            ("return await parallel([() => workflow('otro')])", "no puede llamar a otro"),
            ("return await parallel([() => agent('')])", "necesita el pedido"),
            ("const a = 1\nreturn a.b.c", "El guion falló: TypeError"),
        ] {
            let e = format!("{:#}", play(body, None, 9, echo).await.0.unwrap_err());
            assert!(e.contains(why), "{e}");
        }
    }

    #[tokio::test]
    async fn it_can_wait_a_while() {
        let body = "const t = setTimeout(() => log('nunca'), 5); clearTimeout(t); const w = Promise.race([new Promise(r => setTimeout(r, 30, 'tarde')), new Promise(r => setTimeout(() => r('antes'), 10))]); return [await w, budget.total, budget.remaining() > 1e9]";
        let (r, seen) = play(body, None, 9, echo).await;
        assert_eq!(r.unwrap(), json!(["antes", null, true]));
        assert!(seen.is_empty(), "{seen:?}");
    }

    #[test]
    fn knows_which_models_and_agents_it_names() {
        let s = script("await agent('a', {model: 'claude/sonnet', agentType: \"p:x\"}); await agent('b', {'model': `ollama/q:9b`, model: args.m})");
        assert_eq!(s.names("model").into_iter().collect::<Vec<_>>(), ["claude/sonnet", "ollama/q:9b"]);
        assert_eq!(s.names("agentType").into_iter().collect::<Vec<_>>(), ["p:x"]);
    }

    #[test]
    fn saved_ones_are_found_by_file_or_name() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("p");
        let put = |path: &str, name: &str| {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("export const meta = {{ name: '{name}', description: 'd' }}\n")).unwrap();
        };
        put("p/.kravn/workflows/a.js", "revisar");
        put(".claude/workflows/b.js", "b");
        put(".claude/plugins/synced/c/seg/workflows/scan.js", "scan");
        std::fs::create_dir_all(home.path().join(".claude/plugins/synced/c/seg/.claude-plugin")).unwrap();
        std::fs::write(home.path().join(".claude/plugins/synced/c/seg/.claude-plugin/plugin.json"), r#"{"name":"seguridad"}"#).unwrap();
        for (name, file) in [("a", "a.js"), ("revisar", "a.js"), ("b", "b.js"), ("seguridad:scan", "scan.js")] {
            assert!(find(home.path(), &cwd, name).unwrap().ends_with(file), "{name}");
        }
        assert_eq!(list(home.path(), &cwd).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["revisar", "b"]);
        assert!(find(home.path(), &cwd, "nada").unwrap_err().to_string().contains("Hay: revisar, b"));
    }
}
