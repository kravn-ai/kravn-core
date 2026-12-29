//! Comprueba que la respuesta de un agente sea el JSON que se le pidió.
//! Cubre lo que usan los workflows, no todo JSON Schema: lo que no conoce, no lo exige.

use regex::Regex;
use serde_json::Value;

/// Errores que se le muestran al agente por vez.
const SHOWN: usize = 6;

/// El JSON que hay en una respuesta, aunque venga con texto alrededor. `Err`: qué corregir.
pub fn read(text: &str, schema: &Value) -> Result<Value, String> {
    let found = values(text);
    let mut first = None;
    // El último es el resultado: antes puede haber un ejemplo o un borrador.
    for v in found.iter().rev() {
        // Un modelo chico puede escribir la llamada a la herramienta en vez del resultado.
        let inside = ["StructuredOutput", "arguments", "input", "parameters"].iter().filter_map(|k| v.get(k));
        for v in std::iter::once(v).chain(inside) {
            let errors = check(v, schema);
            if errors.is_empty() {
                return Ok(v.clone());
            }
            first.get_or_insert(errors);
        }
    }
    Err(first.map_or_else(|| "no hay un JSON completo en la respuesta".into(), |e| e.join("\n")))
}

fn values(text: &str) -> Vec<Value> {
    let mut found = vec![];
    if let Ok(v) = serde_json::from_str(text.trim()) {
        return vec![v];
    }
    let mut at = 0;
    while let Some(i) = text[at..].find(['{', '[']) {
        at += i;
        let mut all = serde_json::Deserializer::from_str(&text[at..]).into_iter::<Value>();
        match all.next() {
            Some(Ok(v)) => {
                at += all.byte_offset();
                found.push(v);
            }
            _ => at += 1,
        }
    }
    found
}

pub fn check(value: &Value, schema: &Value) -> Vec<String> {
    let mut errors = vec![];
    walk(value, schema, "", &mut errors);
    errors.truncate(SHOWN);
    errors
}

fn walk(v: &Value, s: &Value, at: &str, out: &mut Vec<String>) {
    let mut bad = |why: String| out.push(format!("{}: {why}", if at.is_empty() { "raíz" } else { at }));
    if let Some(types) = kinds(&s["type"]) {
        if !types.iter().any(|t| is(v, t)) {
            return bad(format!("tiene que ser {}", types.join(" o ")));
        }
    }
    if let Some(all) = s["enum"].as_array() {
        if !all.contains(v) {
            bad(format!("tiene que ser uno de {}", s["enum"]));
        }
    }
    if s.get("const").is_some_and(|c| c != v) {
        bad(format!("tiene que ser {}", s["const"]));
    }
    let mut range = |n: f64, min: &str, max: &str, what: &str| {
        if s[min].as_f64().is_some_and(|m| n < m) {
            bad(format!("{what} mínimo: {}", s[min]));
        }
        if s[max].as_f64().is_some_and(|m| n > m) {
            bad(format!("{what} máximo: {}", s[max]));
        }
    };
    match v {
        Value::Number(n) => range(n.as_f64().unwrap_or_default(), "minimum", "maximum", "valor"),
        Value::String(t) => {
            range(t.chars().count() as f64, "minLength", "maxLength", "largo");
            // Una expresión que este motor no entiende no se puede exigir.
            if s["pattern"].as_str().and_then(|p| Regex::new(p).ok()).is_some_and(|r| !r.is_match(t)) {
                bad(format!("no cumple el patrón {}", s["pattern"]));
            }
        }
        Value::Array(all) => {
            range(all.len() as f64, "minItems", "maxItems", "cantidad");
            if s["items"].is_object() {
                all.iter().enumerate().for_each(|(i, v)| walk(v, &s["items"], &format!("{at}[{i}]"), out));
            }
        }
        Value::Object(all) => {
            for key in s["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !all.contains_key(key) {
                    bad(format!("falta `{key}`"));
                }
            }
            for (key, v) in all {
                let own = s["properties"].get(key);
                match own.or_else(|| Some(&s["additionalProperties"]).filter(|a| a.is_object())) {
                    Some(s) => walk(v, s, &if at.is_empty() { key.clone() } else { format!("{at}.{key}") }, out),
                    None if s["additionalProperties"] == false => out.push(format!("{}: sobra `{key}`", if at.is_empty() { "raíz" } else { at })),
                    None => {}
                }
            }
        }
        _ => {}
    }
    for s in s["allOf"].as_array().into_iter().flatten() {
        walk(v, s, at, out);
    }
    for key in ["anyOf", "oneOf"] {
        let Some(all) = s[key].as_array().filter(|a| !a.is_empty()) else { continue };
        if !all.iter().any(|s| check(v, s).is_empty()) {
            out.push(format!("{}: no cumple ninguna de las formas posibles", if at.is_empty() { "raíz" } else { at }));
        }
    }
}

fn kinds(v: &Value) -> Option<Vec<&str>> {
    match v {
        Value::String(t) => Some(vec![t]),
        Value::Array(all) => Some(all.iter().filter_map(Value::as_str).collect()),
        _ => None,
    }
}

fn is(v: &Value, kind: &str) -> bool {
    match kind {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => v.as_f64().is_some_and(|n| n.fract() == 0.0),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_answer_among_other_text() {
        let s = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]});
        let yes = json!({"ok": true});
        for text in [
            "{\"ok\": true}",
            "Listo:\n```json\n{\"ok\": true}\n```\nEso es todo.",
            "Usé el {formato} pedido. {\"ok\": true}",
            "Ejemplo {\"ok\": false}. Resultado: {\"ok\": true}",
            "{\"name\": \"StructuredOutput\", \"arguments\": {\"ok\": true}}",
        ] {
            assert_eq!(read(text, &s), Ok(yes.clone()), "{text}");
        }
        assert!(read("no encontré nada", &s).unwrap_err().contains("no hay un JSON"));
        assert!(read("{\"ok\": tr", &s).is_err());
        assert_eq!(read("{\"otro\": 1}", &s).unwrap_err(), "raíz: falta `ok`");
    }

    #[test]
    fn says_what_is_wrong_and_where() {
        let s = json!({"type": "object", "additionalProperties": false, "properties": {
            "level": {"enum": ["alto", "bajo"]},
            "items": {"type": "array", "maxItems": 2, "items": {"type": "object", "properties": {"line": {"type": "integer", "minimum": 1}, "id": {"type": "string", "pattern": "^F[0-9]+$"}}}},
            "note": {"type": ["string", "null"]},
        }});
        assert_eq!(check(&json!({"level": "alto", "items": [{"line": 3, "id": "F1"}], "note": null}), &s), Vec::<String>::new());
        let errors = check(&json!({"level": "medio", "items": [{"line": 0, "id": "x"}, {"line": 1.5}, 3], "extra": 1}), &s).join("\n");
        for part in ["level: tiene que ser uno de", "items: cantidad máximo: 2", "items[0].line: valor mínimo: 1", "items[0].id: no cumple el patrón", "items[1].line: tiene que ser integer"] {
            assert!(errors.contains(part), "{part}\n{errors}");
        }
        assert_eq!(check(&json!({"extra": 1}), &s), ["raíz: sobra `extra`"]);
        assert_eq!(check(&json!(5), &json!({"anyOf": [{"type": "string"}, {"type": "integer"}]})), Vec::<String>::new());
        assert_eq!(check(&json!(true), &json!({"anyOf": [{"type": "string"}]})).len(), 1);
    }
}
