//! Las integraciones de Kravn: Jira, Google Cloud, Teams y las demás, cada una un servidor de herramientas. Las usan el
//! gateway (`kravn-mcp`), el editor y la app.
//!
//! Acá no se guarda nada ni se decide quién puede usar qué: eso es de cada programa. Un conector recibe su configuración
//! en cada llamada y sale a la red por el [`api::Host`] que le dieron. Cómo se usa: `docs/connectors.md`.

pub mod api;
pub mod cache;
pub mod js;
pub mod outbound;
pub mod sdk;
pub mod servers;
pub mod stdio;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod text;
pub mod tls;
pub mod worker;
