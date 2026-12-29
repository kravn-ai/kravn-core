//! Los agentes de Claude Code que se cortaron porque se cerró el programa que los corría.
//!
//! Claude Code le avisa al modelo solo si la conversación no se resumió después de abrirlos.
//! Si no, el modelo los sigue esperando y dice que trabajan.
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

const NOTICE: &str = "<aviso_de_kravn>\nSe cortaron sin terminar";

#[derive(Debug, Clone, PartialEq)]
pub struct Cut {
    pub id: String,
    pub name: String,
}

/// El archivo donde Claude Code guarda la conversación.
pub fn transcript(home: &Path, session: &str) -> Option<PathBuf> {
    crate::skills::entries(&home.join(".claude/projects")).into_iter().map(|p| p.join(format!("{session}.jsonl"))).find(|p| p.is_file())
}

/// La acción que abrió a un agente: sus pasos la nombran aunque después se lo retome con un mensaje.
pub fn opener(home: &Path, session: &str, agent: &str) -> Option<String> {
    let meta = transcript(home, session)?.with_extension("").join(format!("subagents/agent-{agent}.meta.json"));
    let v: Value = serde_json::from_slice(&std::fs::read(meta).ok()?).ok()?;
    Some(v["toolUseId"].as_str()?.into())
}

/// Los que se abrieron o se retomaron y nunca avisaron que terminaron.
pub fn unfinished(file: &Path) -> Vec<Cut> {
    let Ok(file) = std::fs::File::open(file) else { return vec![] };
    let mut names: HashMap<String, String> = HashMap::new();
    let mut open: Vec<String> = vec![];
    for line in BufReader::new(file).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        // Pueden ser miles de renglones largos: se leen solo los que importan.
        if !["async_launched", "<task-id>", "SendMessage", "<aviso_de_kravn>"].iter().any(|k| line.contains(k)) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["isSidechain"] == true {
            continue;
        }
        let blocks = || v["message"]["content"].as_array().into_iter().flatten();
        match v["type"].as_str().unwrap_or_default() {
            "assistant" => {
                for to in blocks().filter(|c| c["name"] == "SendMessage").filter_map(|c| c["input"]["to"].as_str()) {
                    if names.contains_key(to) && !open.iter().any(|o| o == to) {
                        open.push(to.into());
                    }
                }
            }
            "user" | "queue-operation" | "attachment" => {
                let r = &v["toolUseResult"];
                if let (true, Some(id)) = (r["status"] == "async_launched", r["agentId"].as_str()) {
                    names.insert(id.into(), r["description"].as_str().unwrap_or_default().into());
                    open.push(id.into());
                }
                let texts = blocks().filter_map(|c| c["text"].as_str()).chain(v["content"].as_str()).chain(v["message"]["content"].as_str()).chain(v["attachment"]["prompt"].as_str());
                for text in texts {
                    if text.starts_with("<task-notification>") {
                        if let Some((id, _)) = text.split_once("<task-id>").and_then(|t| t.1.split_once("</task-id>")) {
                            open.retain(|o| o != id);
                        }
                    }
                    // Ya se le dijo.
                    if text.starts_with(NOTICE) {
                        open.clear();
                    }
                }
            }
            _ => {}
        }
    }
    open.into_iter().map(|id| Cut { name: names[&id].clone(), id }).collect()
}

pub fn notice(cut: &[Cut]) -> String {
    let who: Vec<String> = cut.iter().map(|c| format!("«{}» ({})", c.name, c.id)).collect();
    format!("{NOTICE} estos agentes tuyos, porque se cerró el programa que los corría: {}. Ya no trabajan ni te van a avisar: no los esperes ni digas que siguen. Si su parte todavía hace falta, fijate qué dejaron hecho y retomalos con `SendMessage` a su id, porque recuerdan lo que ya hicieron, o abrí otros. Los comandos que habías dejado en segundo plano también se cortaron.\n</aviso_de_kravn>", who.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_agents_that_never_finished() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("s.jsonl");
        let launch = |id: &str| json!({"type": "user", "toolUseResult": {"status": "async_launched", "agentId": id, "description": format!("Parte {id}")}, "message": {"content": [{"type": "tool_result", "content": "x"}]}});
        let end = |id: &str| json!({"type": "queue-operation", "operation": "enqueue", "content": format!("<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>")});
        let again = |id: &str| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "SendMessage", "input": {"to": id}}]}});
        let mut rows = vec![launch("z"), json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": "<task-notification>\n<task-id>z</task-id>"}}), launch("a"), launch("b"), launch("c"), end("a"), end("b"), again("b"), again("otra-sesion"), json!({"type": "system", "subtype": "compact_boundary"})];
        // Que se lo nombre en un resultado no quiere decir que haya terminado.
        rows.push(json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "<task-notification><task-id>c</task-id>"}]}}));
        let mut check = |more: Option<Value>| {
            rows.extend(more);
            std::fs::write(&file, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
            unfinished(&file)
        };
        let cut = check(None);
        assert_eq!(cut.iter().map(|c| (c.id.as_str(), c.name.as_str())).collect::<Vec<_>>(), [("c", "Parte c"), ("b", "Parte b")]);
        // Se avisa una sola vez.
        assert!(check(Some(json!({"type": "user", "message": {"content": [{"type": "text", "text": "seguí"}, {"type": "text", "text": notice(&cut)}]}}))).is_empty());
        assert_eq!(check(Some(again("c"))).len(), 1);
        assert!(unfinished(Path::new("/no/existe")).is_empty());
    }
}
