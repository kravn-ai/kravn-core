//! Idioma de lo que se muestra: el panel y la app. Los textos se escriben en español, que es la clave, y cada idioma tiene su archivo en
//! `locales`. Quien arranca pasa el elegido. También traduce lo que arma el núcleo, porque un `{}`
//! acepta cualquier texto en ese lugar.

use std::collections::HashMap;
use std::sync::OnceLock;

static CHOSEN: OnceLock<(String, Texts)> = OnceLock::new();

/// `tag`: el del estándar, como `pt-BR`. `texts`: el archivo del idioma, vacío para español.
pub fn choose(tag: &str, texts: &str) {
    let _ = CHOSEN.set((tag.into(), Texts::new(texts)));
}

/// Para dar formato a fechas y números.
pub fn tag() -> &'static str {
    CHOSEN.get().map_or("es", |c| c.0.as_str())
}

/// El texto en el idioma elegido. Si no está en el archivo, queda como vino.
pub fn say(text: &str) -> String {
    CHOSEN.get().and_then(|c| c.1.translate(text)).unwrap_or_else(|| text.into())
}

#[derive(Default)]
struct Texts {
    exact: HashMap<String, String>,
    /// Los que tienen lugares para completar, del más específico al más general.
    patterns: Vec<(String, String)>,
}

impl Texts {
    fn new(json: &str) -> Self {
        let exact: HashMap<String, String> = serde_json::from_str(json).unwrap_or_default();
        let mut patterns: Vec<(String, String)> = exact.iter().filter(|(es, _)| es.contains("{}")).map(|(a, b)| (a.clone(), b.clone())).collect();
        patterns.sort_by_key(|(es, _)| (std::cmp::Reverse(es.replace("{}", "").len()), es.clone()));
        Texts { exact, patterns }
    }

    fn translate(&self, text: &str) -> Option<String> {
        if let Some(found) = self.exact.get(text) {
            return Some(found.clone());
        }
        self.patterns.iter().find_map(|(es, to)| {
            let found = holes(es, text)?;
            // El valor puede ser otro mensaje: "Codex: tardó demasiado en responder".
            let values: Vec<String> = found.into_iter().map(|v| self.translate(v).unwrap_or_else(|| v.into())).collect();
            Some(fill(to, &values))
        })
    }
}

/// `{}` toma el valor que sigue y `{2}` el segundo, para los idiomas con otro orden.
fn fill(text: &str, values: &[String]) -> String {
    let mut pieces = text.split('{');
    let mut out = pieces.next().unwrap_or_default().to_string();
    let mut next = 0;
    for piece in pieces {
        match piece.split_once('}') {
            Some((n, rest)) if n.is_empty() || n.parse::<usize>().is_ok_and(|n| n > 0) => {
                let at = n.parse().map_or(next, |n: usize| n - 1);
                next += 1;
                out += values.get(at).map_or("", |v| v);
                out += rest;
            }
            _ => out = out + "{" + piece,
        }
    }
    out
}

/// "hace {} min" y "hace 5 min" → ["5"].
fn holes<'a>(pattern: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let mut pieces = pattern.split("{}");
    let mut rest = text.strip_prefix(pieces.next()?)?;
    let mut found = vec![];
    let mut pieces = pieces.peekable();
    while let Some(piece) = pieces.next() {
        let at = match pieces.peek() {
            None => rest.ends_with(piece).then(|| rest.len() - piece.len())?,
            Some(_) => rest.find(piece)?,
        };
        found.push(&rest[..at]);
        rest = &rest[at + piece.len()..];
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_messages_are_translated_with_their_values() {
        let t = Texts::new(include_str!("../../../locales/en.json"));
        let see = |s: &str| t.translate(s);
        assert_eq!(see("hace 5 min").unwrap(), "5 min ago");
        assert_eq!(see("De la sesión «Arreglar login» · haiku").unwrap(), "From session “Arreglar login” · haiku");
        assert_eq!(see("Leer /a/b.rs").unwrap(), "Read /a/b.rs");
        assert_eq!(see("Codex: tardó demasiado en responder").unwrap(), "Codex: took too long to answer");
        assert_eq!(fill("{2}的{1}", &["a".into(), "b".into()]), "b的a");
        assert_eq!(see("github · list_issues"), None);
        assert_eq!(say("Leer /a/b.rs"), "Leer /a/b.rs");
    }
}
