//! Las integraciones incluidas en Kravn. Cada una es un archivo de código y un `.json` con su ficha y sus
//! herramientas.

pub mod argocd;
pub mod atlassian;
pub mod aws;
pub mod azure;
pub mod confluence;
pub mod gcp;
pub mod gmail;
pub mod http;
pub mod jira;
pub mod jira_sm;
pub mod kubernetes;
pub mod linkedin;
pub mod mail;
pub mod microsoft;
pub mod oauth;
pub mod odoo;
pub mod outlook;
pub mod sharepoint;
pub mod teams;
pub mod tempo;
pub mod testmo;
pub mod zoho;

use crate::api::Host;
use crate::sdk::Server;
use std::sync::Arc;

/// Todas, en el orden en que las muestra el panel. Una sola vez por proceso: algunas guardan adentro las
/// fichas de acceso que piden.
pub fn servers(host: &Arc<dyn Host>) -> Vec<Arc<dyn Server>> {
    let host = || host.clone();
    vec![
        Arc::new(sharepoint::Sharepoint::new(host())),
        Arc::new(teams::Teams::new(host())),
        Arc::new(jira::Jira(host())),
        Arc::new(tempo::Tempo(host())),
        Arc::new(testmo::Testmo(host())),
        Arc::new(confluence::Confluence(host())),
        Arc::new(odoo::Odoo::new(host())),
        Arc::new(zoho::Zoho::new(host())),
        Arc::new(azure::Azure::new(host())),
        Arc::new(aws::Aws(host())),
        Arc::new(gcp::Gcp::new(host())),
        Arc::new(kubernetes::Kubernetes::new(host())),
        Arc::new(argocd::ArgoCd(host())),
        Arc::new(gmail::Gmail::new(host())),
        Arc::new(outlook::Outlook::new(host())),
        Arc::new(linkedin::LinkedIn::new(host())),
        Arc::new(http::Http(host())),
    ]
}
