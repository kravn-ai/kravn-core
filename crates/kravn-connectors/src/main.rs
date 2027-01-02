//! Un conector como programa: habla MCP por la entrada y la salida, que es como lo pueden usar Claude Code, Codex y
//! cualquier otro cliente.
//!
//!     kravn-connector                           cuáles hay
//!     kravn-connector kravn-jira config.json   sirve Jira con esa configuración
//!
//! La configuración va en un archivo porque tiene claves: en la línea de comandos las vería cualquier otro programa.

use anyhow::{bail, Context, Result};
use kravn_connectors::{api::Live, sdk::Config, servers, stdio, worker};
use std::path::Path;
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<()> {
    worker::serve_if_asked();
    let args: Vec<_> = std::env::args().skip(1).collect();
    let all = servers::servers(&(Arc::new(Live::desktop()) as _));
    let [id, config] = &args[..] else {
        for server in all {
            let about = &server.definition().manifest;
            println!("{}\t{}", about.id, about.name);
        }
        return Ok(());
    };
    let server = all.iter().find(|s| s.definition().manifest.id == *id);
    let Some(server) = server else {
        bail!("there is no connector called \"{id}\"");
    };
    let config = read(Path::new(config))?;
    let input = tokio::io::BufReader::new(tokio::io::stdin());
    stdio::serve(server.clone(), config, input, tokio::io::stdout()).await
}

/// El error no muestra el contenido: tiene claves.
fn read(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path).context("the configuration could not be read")?;
    serde_json::from_str(&text)
        .ok()
        .context("the configuration is not a JSON object")
}
