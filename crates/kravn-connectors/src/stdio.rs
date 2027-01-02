//! Sirve un conector por MCP, un mensaje JSON por línea.

use crate::sdk::{Args, Call, Config, Server, ToolResult};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// Las que se entienden, de la más nueva a la más vieja.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const NOT_JSON: i64 = -32700;
const NOT_A_REQUEST: i64 = -32600;
const NO_METHOD: i64 = -32601;
const BAD_PARAMS: i64 = -32602;
const FAILED: i64 = -32603;

/// Contesta hasta que se cierre la entrada. Varios pedidos corren a la vez: uno lento no frena a los demás.
pub async fn serve(
    server: Arc<dyn Server>,
    config: Config,
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    let config = Arc::new(config);
    let (answers, mut ready) = mpsc::unbounded_channel::<Value>();
    let read = async move {
        let mut lines = input.lines();
        let mut running = JoinSet::new();
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let (server, config, answers) = (server.clone(), config.clone(), answers.clone());
            running.spawn(async move {
                if let Some(answer) = answer(&*server, &config, &line).await {
                    let _ = answers.send(answer);
                }
            });
        }
        // Lo que ya se pidió se contesta igual.
        running.join_all().await;
        anyhow::Ok(())
    };
    let write = async {
        while let Some(answer) = ready.recv().await {
            output.write_all(format!("{answer}\n").as_bytes()).await?;
            output.flush().await?;
        }
        anyhow::Ok(())
    };
    tokio::try_join!(read, write)?;
    Ok(())
}

/// `None` para un aviso, que no se contesta.
async fn answer(server: &dyn Server, config: &Config, line: &str) -> Option<Value> {
    let wrong = |id: &Value, code: i64, message: String| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } });
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Some(wrong(&Value::Null, NOT_JSON, "Parse error".into()));
    };
    let Some(method) = request["method"].as_str() else {
        return Some(wrong(&Value::Null, NOT_A_REQUEST, "Invalid Request".into()));
    };
    let id = request.get("id")?;
    Some(
        match handle(server, config, method, &request["params"]).await {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => wrong(id, code, message),
        },
    )
}

async fn handle(
    server: &dyn Server,
    config: &Config,
    method: &str,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let failed = |error: anyhow::Error| (FAILED, error.to_string());
    let name = |field: &str| {
        let value = params[field].as_str();
        value.ok_or((BAD_PARAMS, format!("\"{field}\" is missing")))
    };
    let args: Args = params["arguments"].as_object().cloned().unwrap_or_default();
    Ok(match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let known = VERSIONS.iter().find(|v| **v == asked);
            let about = &server.definition().manifest;
            json!({
                "protocolVersion": known.unwrap_or(&VERSIONS[0]),
                "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                "serverInfo": { "name": about.id, "title": about.name, "version": about.version },
            })
        }
        "ping" => Value::Object(Map::new()),
        "tools/list" => json!({ "tools": server.tools(config).await.map_err(failed)? }),
        "tools/call" => {
            let call = Call::default();
            let done = server.call(name("name")?, &args, config, &call);
            // Una herramienta que falla se lo cuenta al modelo, que puede probar otra cosa.
            let done = done
                .await
                .unwrap_or_else(|error| ToolResult::error(error.to_string()));
            json!(done)
        }
        "resources/list" => json!({ "resources": server.resources(config).await.map_err(failed)? }),
        "resources/read" => server.read(name("uri")?, config).await.map_err(failed)?,
        "prompts/list" => json!({ "prompts": server.prompts(config).await.map_err(failed)? }),
        "prompts/get" => {
            let prompt = server.prompt(name("name")?, &args, config);
            prompt.await.map_err(failed)?
        }
        _ => return Err((NO_METHOD, format!("Method not found: {method}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Replay;

    async fn talk(lines: &[&str]) -> Vec<Value> {
        let all = crate::servers::servers(&(Arc::new(Replay::at(0)) as _));
        let jira = all
            .into_iter()
            .find(|s| s.definition().manifest.id.contains("jira"));
        let mut out = Vec::new();
        let input = lines.join("\n");
        serve(jira.unwrap(), Config::new(), input.as_bytes(), &mut out)
            .await
            .unwrap();
        let out = String::from_utf8(out).unwrap();
        let mut out: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        out.sort_by_key(|a| a["id"].as_i64());
        out
    }

    #[tokio::test]
    async fn a_client_can_use_a_connector() {
        let said = talk(&[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"no_existe"}}"#,
        ])
        .await;
        assert_eq!(said.len(), 3, "un aviso no se contesta");
        assert_eq!(said[0]["result"]["protocolVersion"], "2025-03-26");
        assert!(said[1]["result"]["tools"].as_array().unwrap().len() > 3);
        assert_eq!(said[2]["result"]["isError"], true);
    }

    #[tokio::test]
    async fn what_is_not_a_request_is_an_error() {
        for (line, code) in [
            ("{", NOT_JSON),
            ("[]", NOT_A_REQUEST),
            (r#"{"id":1,"method":"otra"}"#, NO_METHOD),
            (r#"{"id":1,"method":"tools/call","params":{}}"#, BAD_PARAMS),
        ] {
            assert_eq!(talk(&[line]).await[0]["error"]["code"], code, "{line}");
        }
    }
}
