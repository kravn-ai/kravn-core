//! Lo consumido de cada plan pago. Se lo pregunta al programa oficial de cada empresa, sin abrir una conversación:
//! no gasta del plan, y Kravn no ve la clave de la cuenta.

use std::process::Stdio;
use std::time::Duration;

use kravn_protocol::{Limit, Plan, ProviderId};
use serde_json::{json, Value};

use crate::detect::{find_antigravity, find_claude, find_codex, query, Env};
use crate::providers::{claude, codex};

const LATER: &str = "No se pudo consultar. Probá de nuevo en un rato";

/// `None`: no es pago o no está instalado.
pub async fn read(env: &Env, provider: ProviderId) -> Option<Plan> {
    // Fuera de cualquier proyecto: el consumo es de la cuenta, y así no se cargan los programas del proyecto.
    let away = std::env::temp_dir();
    match provider {
        ProviderId::Claude => {
            let mut cmd = tokio::process::Command::new(find_claude(env)?);
            cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config"]).current_dir(away);
            claude::clean_env(&mut cmd);
            let ask = |id: &str, request: Value| json!({"type": "control_request", "request_id": id, "request": request});
            let all = vec![ask("kravn-init", json!({"subtype": "initialize"})), ask("kravn-usage", json!({"subtype": "get_usage", "skip_behaviors": true}))];
            let r = query(cmd, all, 1, |v| v["type"] == "control_response" && v["response"]["request_id"] == "kravn-usage").await;
            Some(r.map_or_else(|_| failed(provider, LATER), |r| of_claude(&r[0]["response"])))
        }
        ProviderId::Codex => {
            let mut cmd = tokio::process::Command::new(find_codex(env)?);
            cmd.arg("app-server").current_dir(away);
            let client = json!({"name": "kravn-code", "title": "Kravn Code", "version": env!("CARGO_PKG_VERSION")});
            let all = vec![
                json!({"id": 1, "method": "initialize", "params": {"clientInfo": client}}),
                json!({"method": "initialized"}),
                json!({"id": 2, "method": "account/read", "params": {}}),
                json!({"id": 3, "method": "account/rateLimits/read"}),
            ];
            let r = query(cmd, all, 2, |v| v.get("method").is_none() && v["id"].as_u64().is_some_and(|i| i > 1)).await;
            Some(r.map_or_else(|_| failed(provider, LATER), |mut r| {
                r.sort_by_key(|v| v["id"].as_u64());
                of_codex(&r[0]["result"]["account"], &r[1])
            }))
        }
        ProviderId::Antigravity => {
            let mut cmd = tokio::process::Command::new(find_antigravity(env)?);
            cmd.args(["usage", "--json"]).current_dir(away).stdin(Stdio::null()).kill_on_drop(true);
            let said = tokio::time::timeout(Duration::from_secs(30), cmd.output()).await.ok().and_then(Result::ok);
            Some(said.map_or_else(|| failed(provider, LATER), |o| of_antigravity(&serde_json::from_slice(&o.stdout).unwrap_or_default())))
        }
        ProviderId::Ollama => {
            let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(10)).build().ok()?;
            let me: Value = http.post(format!("{}/api/me", env.ollama_url)).json(&json!({})).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
            let used = async { http.get(format!("{}/api/usage", env.ollama_url)).send().await.ok()?.error_for_status().ok()?.json::<Value>().await.ok() }.await;
            let cloud = crate::detect::ollama_has(&env.ollama_url).await.is_some_and(|all| all.iter().any(|(name, _)| name.ends_with("cloud")));
            of_ollama(&me, used, cloud)
        }
    }
}

fn failed(provider: ProviderId, reason: &str) -> Plan {
    Plan { provider, name: None, limits: vec![], extra: None, reason: Some(reason.into()) }
}

/// "max" → "Max".
fn name(v: &Value) -> Option<String> {
    let mut letters = v.as_str().filter(|n| *n != "unknown")?.chars();
    Some(letters.next()?.to_uppercase().chain(letters).collect())
}

fn of_claude(r: &Value) -> Plan {
    let id = ProviderId::Claude;
    if r["subtype"] != "success" {
        return failed(id, "Actualizá Claude Code para ver lo consumido");
    }
    let (r, all) = (&r["response"], &r["response"]["rate_limits"]);
    let name = name(&r["subscription_type"]);
    if r["rate_limits_available"] == true && !all.is_object() {
        return Plan { name, ..failed(id, LATER) };
    }
    let one = |name: String, w: &Value| Some(Limit { name, percent: w["utilization"].as_f64()?.round() as u32, resets: w["resets_at"].as_str().and_then(crate::outside::seconds) });
    let mut limits: Vec<Limit> = ["five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet"].iter().filter_map(|k| one(claude::window(k), &all[k])).collect();
    for m in all["model_scoped"].as_array().into_iter().flatten() {
        let new = m["display_name"].as_str().and_then(|n| one(format!("Semana, {n}"), m));
        limits.extend(new.filter(|n| !limits.iter().any(|l| l.name.eq_ignore_ascii_case(&n.name))));
    }
    let more = &all["extra_usage"];
    let money = |k: &str| Some(format!("{:.2}", more[k].as_f64()? / 10f64.powi(more["decimal_places"].as_i64().unwrap_or(2) as i32)));
    let extra = money("used_credits").filter(|_| more["is_enabled"] == true).map(|used| {
        let top = money("monthly_limit").map_or(String::new(), |m| format!(" / {m}"));
        ("Uso adicional".into(), format!("{used}{top} {}", more["currency"].as_str().unwrap_or("USD")))
    });
    Plan { provider: id, name, limits, extra, reason: None }
}

fn of_codex(account: &Value, r: &Value) -> Plan {
    let id = ProviderId::Codex;
    if r["error"].is_object() {
        // Con una clave de la API no hay plan: se paga por uso.
        let reason = (account["type"] != "apiKey").then(|| LATER.into());
        return Plan { provider: id, name: None, limits: vec![], extra: None, reason };
    }
    let r = &r["result"]["rateLimits"];
    let credits = r["credits"]["balance"].as_str().filter(|_| r["credits"]["hasCredits"] == true && r["credits"]["unlimited"] != true);
    let name = name(&r["planType"]).or_else(|| name(&account["planType"]));
    Plan { provider: id, name, limits: codex::windows(r), extra: credits.map(|c| ("Créditos disponibles".into(), c.into())), reason: None }
}

fn of_antigravity(v: &Value) -> Plan {
    let id = ProviderId::Antigravity;
    let groups = v["command"]["data"]["groups"].as_array().cloned().unwrap_or_default();
    let mut limits = vec![];
    for g in &groups {
        for b in g["buckets"].as_array().into_iter().flatten() {
            let Some(left) = b["remaining_fraction"].as_f64() else { continue };
            let text = |k: &str| b[k].as_str().unwrap_or_default();
            // Cada grupo de modelos tiene su propio límite.
            let group = g["name"].as_str().filter(|_| groups.len() > 1);
            let name = match (text("window"), group) {
                ("weekly", None) => "Semana".into(),
                ("weekly", Some(g)) => format!("Semana, {g}"),
                (w, None) if w.starts_with('5') || w.starts_with("five") => "5 horas".into(),
                (w, Some(g)) if w.starts_with('5') || w.starts_with("five") => format!("5 horas, {g}"),
                (_, None) => text("name").into(),
                (_, Some(g)) => format!("{}, {g}", text("name")),
            };
            limits.push(Limit { name, percent: ((1.0 - left) * 100.0).round().clamp(0.0, 100.0) as u32, resets: crate::outside::seconds(text("reset_time")) });
        }
    }
    if limits.is_empty() { failed(id, LATER) } else { Plan { provider: id, name: None, limits, extra: None, reason: None } }
}

/// `None`: una cuenta gratis que no usa la nube no tiene nada para mostrar.
fn of_ollama(me: &Value, used: Option<Value>, cloud: bool) -> Option<Plan> {
    let total = used.as_ref().map(|u| &u["totals"]);
    let paid = me["plan"].as_str().is_some_and(|p| !p.is_empty() && p != "free");
    if !paid && !cloud && total.is_none_or(|t| t["request_count"].as_u64().unwrap_or(0) == 0) {
        return None;
    }
    let spent = total.and_then(|t| t["usage_usd"].as_f64()).map(|usd| ("Últimos 7 días".into(), format!("{usd:.2} USD")));
    let reason = spent.is_none().then(|| "Actualizá Ollama para ver lo consumido".into());
    Some(Plan { provider: ProviderId::Ollama, name: name(&me["plan"]), limits: vec![], extra: spent, reason })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_says(limits: Value) -> Plan {
        of_claude(&json!({"subtype": "success", "response": {"subscription_type": "max", "rate_limits_available": true, "rate_limits": limits}}))
    }

    fn seen(p: &Plan) -> Vec<(&str, u32, Option<u64>)> {
        p.limits.iter().map(|l| (l.name.as_str(), l.percent, l.resets)).collect()
    }

    #[test]
    fn claude_shows_each_limit_and_the_extra_usage() {
        let week = json!({"utilization": 14.4, "resets_at": "2027-01-05T04:00:00+00:00"});
        let models = json!([{"display_name": "Fable", "utilization": 3, "resets_at": null}, {"display_name": "Opus", "utilization": 9}]);
        let extra = json!({"is_enabled": true, "monthly_limit": 2000, "used_credits": 250, "currency": "EUR", "decimal_places": 2});
        let p = claude_says(json!({"five_hour": null, "seven_day": week, "seven_day_opus": {"utilization": 9}, "tangelo": {"utilization": 1}, "model_scoped": models, "extra_usage": extra}));
        assert_eq!(p.name.as_deref(), Some("Max"));
        assert_eq!(seen(&p), [("Semana", 14, Some(1_799_121_600)), ("Semana, opus", 9, None), ("Semana, Fable", 3, None)]);
        assert_eq!(p.extra, Some(("Uso adicional".into(), "2.50 / 20.00 EUR".into())));
        assert_eq!(claude_says(json!({"extra_usage": {"is_enabled": false, "used_credits": 0}})).extra, None);
    }

    #[test]
    fn it_says_why_there_is_nothing_to_show() {
        assert_eq!(claude_says(Value::Null).reason.as_deref(), Some(LATER));
        assert!(of_claude(&json!({"subtype": "error", "error": "Unsupported"})).reason.unwrap().contains("Actualizá"));
        // Quien paga por uso no tiene límites, y no es un error.
        let api = of_claude(&json!({"subtype": "success", "response": {"subscription_type": null, "rate_limits_available": false, "rate_limits": null}}));
        assert_eq!((api.limits.len(), api.reason), (0, None));
        let error = json!({"error": {"message": "chatgpt authentication required"}});
        assert_eq!(of_codex(&json!({"type": "apiKey"}), &error).reason, None);
        assert_eq!(of_codex(&json!({"type": "chatgpt"}), &error).reason.as_deref(), Some(LATER));
    }

    #[test]
    fn antigravity_shows_what_was_used_and_not_what_is_left() {
        let bucket = |window: &str, left: f64| json!({"name": "x", "window": window, "remaining_fraction": left, "reset_time": "2027-01-05T04:00:00Z"});
        let said = |groups: Value| of_antigravity(&json!({"command": {"data": {"groups": groups}}}));
        assert_eq!(seen(&said(json!([{"name": "Gemini", "buckets": [bucket("weekly", 0.9)]}]))), [("Semana", 10, Some(1_799_121_600))]);
        let two = said(json!([{"name": "Gemini", "buckets": [bucket("weekly", 1.0), bucket("5h", 0.5)]}, {"name": "Claude", "buckets": [bucket("weekly", 0.0)]}]));
        assert_eq!(two.limits.iter().map(|l| (l.name.as_str(), l.percent)).collect::<Vec<_>>(), [("Semana, Gemini", 0), ("5 horas, Gemini", 50), ("Semana, Claude", 100)]);
        assert_eq!(of_antigravity(&Value::Null).reason.as_deref(), Some(LATER));
    }

    #[test]
    fn ollama_only_appears_if_its_cloud_costs_something() {
        let used = |n: u64, usd: f64| Some(json!({"totals": {"request_count": n, "usage_usd": usd}}));
        assert_eq!(of_ollama(&json!({"plan": "free"}), used(0, 0.0), false), None);
        let p = of_ollama(&json!({"plan": "pro"}), used(3, 1.234), false).unwrap();
        assert_eq!((p.name.as_deref(), p.extra), (Some("Pro"), Some(("Últimos 7 días".into(), "1.23 USD".into()))));
        assert!(of_ollama(&json!({"plan": "pro"}), None, false).unwrap().reason.is_some());
        assert!(of_ollama(&json!({"plan": "free"}), used(0, 0.0), true).is_some());
    }

    #[test]
    fn chatgpt_shows_its_plan_and_its_credits() {
        let limits = json!({"primary": {"usedPercent": 7, "windowDurationMins": 300, "resetsAt": 9}, "secondary": {"usedPercent": 1, "windowDurationMins": 10080}, "credits": {"hasCredits": true, "unlimited": false, "balance": "12.5"}, "planType": "plus"});
        let p = of_codex(&Value::Null, &json!({"result": {"rateLimits": limits}}));
        assert_eq!(p.name.as_deref(), Some("Plus"));
        assert_eq!(seen(&p), [("5 horas", 7, Some(9)), ("Semana", 1, None)]);
        assert_eq!(p.extra, Some(("Créditos disponibles".into(), "12.5".into())));
    }
}
