//! Proceso hijo que intercambia un JSON por línea.

use std::process::Stdio;

use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

pub struct JsonProcess {
    tx: mpsc::UnboundedSender<Value>,
    /// Al soltarse, el proceso termina (`kill_on_drop`).
    _child: Child,
    _family: Option<crate::os::Family>,
}

impl JsonProcess {
    /// El receptor se cierra cuando el proceso termina.
    pub fn spawn(mut cmd: Command) -> Result<(Self, mpsc::UnboundedReceiver<Value>)> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("no se pudo iniciar el programa")?;
        let family = crate::os::Family::of(&child);
        let mut stdin = child.stdin.take().context("sin stdin")?;
        let mut lines = BufReader::new(child.stdout.take().context("sin stdout")?).lines();
        let (tx, mut to_child) = mpsc::unbounded_channel::<Value>();
        let (from_child, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(v) = to_child.recv().await {
                if stdin.write_all(format!("{v}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(v) = serde_json::from_str(&line) {
                    if from_child.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        Ok((JsonProcess { tx, _child: child, _family: family }, rx))
    }

    pub fn send(&self, v: Value) -> Result<()> {
        self.tx.send(v).map_err(|_| anyhow!("el programa se cerró"))
    }

    pub fn sender(&self) -> mpsc::UnboundedSender<Value> {
        self.tx.clone()
    }
}
