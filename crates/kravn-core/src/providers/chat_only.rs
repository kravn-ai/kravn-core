//! Modelos de Ollama sin herramientas: solo conversación, sin tocar archivos.

use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Result};
use kravn_protocol::{Event, ProviderId};
use serde_json::{json, Value};
use tokio::task::JoinHandle;

use super::{Events, Turn};

pub struct ChatOnly {
    url: String,
    events: Events,
    history: Arc<Mutex<Vec<Value>>>,
    running: Option<(String, JoinHandle<()>)>,
}

impl ChatOnly {
    pub fn new(url: String, events: Events) -> Self {
        ChatOnly { url, events, history: Arc::default(), running: None }
    }

    pub fn send(&mut self, turn: Turn) -> Result<()> {
        if self.running.as_ref().is_some_and(|(_, t)| !t.is_finished()) {
            bail!("Todavía hay una respuesta en curso");
        }
        let images: Vec<String> = crate::attach::images(&turn.attachments)?.into_iter().map(|i| i.data).collect();
        let mut message = json!({"role": "user", "content": crate::attach::inlined(&turn.text, &turn.attachments)?});
        if !images.is_empty() {
            message["images"] = json!(images);
        }
        let mut history = self.history.lock().unwrap();
        if history.is_empty() && !turn.context.text.is_empty() {
            history.push(json!({"role": "system", "content": turn.context.text}));
        }
        if let Some(past) = turn.past.as_ref().filter(|_| history.iter().all(|m| m["role"] == "system")) {
            history.push(json!({"role": "system", "content": past}));
        }
        history.push(message);
        drop(history);
        let (url, events, history, chat) = (self.url.clone(), self.events.clone(), self.history.clone(), turn.chat.clone());
        let task = tokio::spawn(async move {
            if let Err(e) = reply(&url, &turn, &history, &events).await {
                let _ = events.send(Event::Error { chat: Some(turn.chat.clone()), message: format!("Ollama: {e}") });
            }
            let _ = events.send(Event::Done { chat: turn.chat });
        });
        self.running = Some((chat, task));
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        if let Some((chat, task)) = self.running.take() {
            if !task.is_finished() {
                task.abort();
                let _ = self.events.send(Event::Done { chat });
            }
        }
        Ok(())
    }
}

async fn reply(url: &str, turn: &Turn, history: &Mutex<Vec<Value>>, events: &Events) -> Result<()> {
    let body = json!({"model": turn.model, "messages": *history.lock().unwrap(), "stream": true});
    let http = reqwest::Client::builder().no_proxy().build()?;
    let mut res = http.post(format!("{url}/api/chat")).json(&body).send().await?;
    if res.status().as_u16() == 401 {
        let _ = events.send(Event::SignedOut { chat: turn.chat.clone(), provider: ProviderId::Ollama });
        return Ok(());
    }
    if !res.status().is_success() {
        let v: Value = res.json().await.unwrap_or_default();
        return Err(anyhow!("{}", v["error"].as_str().unwrap_or("no pudo responder")));
    }
    let (mut buf, mut answer) = (Vec::new(), String::new());
    while let Some(chunk) = res.chunk().await? {
        buf.extend_from_slice(&chunk);
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let v: Value = serde_json::from_slice(&line)?;
            if let Some(e) = v["error"].as_str() {
                bail!("{e}");
            }
            let delta = v["message"]["content"].as_str().unwrap_or_default();
            if !delta.is_empty() {
                answer.push_str(delta);
                let _ = events.send(Event::Text { chat: turn.chat.clone(), delta: delta.into() });
            }
        }
    }
    history.lock().unwrap().push(json!({"role": "assistant", "content": answer}));
    Ok(())
}
