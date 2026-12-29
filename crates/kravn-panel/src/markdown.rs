//! Markdown a HTML seguro: lo que escribe un modelo no puede inyectar HTML ni scripts.

use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag};

pub fn render(md: &str) -> String {
    let safe = Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS).map(|e| match e {
        Event::Html(t) | Event::InlineHtml(t) => Event::Text(t),
        // Los modelos cortan la línea cuando quieren que se vea cortada.
        Event::SoftBreak => Event::HardBreak,
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            Event::Start(Tag::Link { link_type, dest_url: safe_url(dest_url), title, id })
        }
        Event::Start(Tag::Image { link_type, title, id, .. }) => {
            // Una imagen remota permitiría enviar datos afuera con solo mostrarla.
            Event::Start(Tag::Image { link_type, dest_url: "".into(), title, id })
        }
        e => e,
    });
    let mut out = String::new();
    html::push_html(&mut out, safe);
    out
}

fn safe_url(url: CowStr<'_>) -> CowStr<'_> {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") { url } else { "".into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_is_escaped() {
        let h = render("<script>x</script>\n\nhola <img src=x onerror=y>");
        assert!(!h.contains("<script>") && !h.contains("<img"), "{h}");
    }

    #[test]
    fn single_line_breaks_are_kept() {
        assert!(render("uno\ndos").contains("uno<br />"));
    }

    #[test]
    fn javascript_links_are_dropped() {
        assert!(!render("[a](javascript:x)").contains("javascript:"));
    }

    #[test]
    fn remote_images_are_not_loaded() {
        assert!(!render("![a](https://x.test/?d=secreto)").contains("x.test"));
    }
}
