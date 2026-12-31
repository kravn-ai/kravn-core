//! Qué sugerir mientras se escribe: comandos con `/` y archivos con `@`.

use kravn_say::say;
use std::collections::HashSet;

use kravn_protocol::{Command, ModelInfo, ProviderId, ProviderStatus};

#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    Command(String),
    /// Búsqueda y posición (en bytes) donde empieza el `@`.
    File(String, usize),
}

pub fn trigger(draft: &str) -> Option<Trigger> {
    if let Some(rest) = draft.strip_prefix('/') {
        if !rest.contains(char::is_whitespace) {
            return Some(Trigger::Command(rest.to_lowercase()));
        }
    }
    let start = draft.rfind(char::is_whitespace).map_or(0, |i| i + draft[i..].chars().next().map_or(1, char::len_utf8));
    draft[start..].strip_prefix('@').map(|q| Trigger::File(q.into(), start))
}

/// Todo lo que se puede usar con un modelo: primero lo de su programa, después lo de las demás herramientas.
pub fn catalog(model: Option<&ModelInfo>, providers: &[ProviderStatus], disk: &[Command]) -> Vec<Command> {
    let own = |p: &&ProviderStatus| model.is_some_and(|m| m.tools && m.provider == p.provider);
    let native = providers.iter().filter(own).flat_map(|p| p.commands.iter().cloned());
    let others = providers.iter().filter(|p| !own(p)).flat_map(|p| &p.commands).chain(disk);
    let others = others.filter(|c| c.path.is_some()).map(|c| Command { inject: true, ..c.clone() });
    let mut seen = HashSet::new();
    // Una copia editada en `.kravn` reemplaza a la original del programa.
    let edited = disk.iter().filter(|c| c.inject).cloned();
    edited.chain(native).chain(others).filter(|c| seen.insert(c.name.clone())).collect()
}

/// Las cuentas que pueden costar plata, y si tienen la sesión iniciada. De Ollama solo cuesta la nube.
/// `known`: de cuáles ya se sabe el consumo.
pub fn paid(providers: &[ProviderStatus], known: &[ProviderId]) -> Vec<(ProviderId, bool)> {
    let costs = |p: &&ProviderStatus| match p.provider {
        ProviderId::Ollama => known.contains(&p.provider) || p.account.is_some() && p.models.iter().any(|m| m.id.ends_with("cloud")),
        _ => p.available || p.account.is_some(),
    };
    [ProviderId::Claude, ProviderId::Codex, ProviderId::Antigravity, ProviderId::Ollama].iter()
        .filter_map(|id| providers.iter().filter(costs).find(|p| p.provider == *id))
        .map(|p| (p.provider, p.account.as_ref().is_none_or(|a| a.signed)))
        .collect()
}

/// Primero los que empiezan igual (con o sin el nombre del plugin), después los que contienen el texto.
pub fn matching(all: &[Command], query: &str) -> Vec<Command> {
    let mut found: Vec<&Command> = all.iter().filter(|c| c.name.to_lowercase().contains(query)).collect();
    found.sort_by_cached_key(|c| {
        let name = c.name.to_lowercase();
        let starts = name.starts_with(query) || name.split(':').any(|part| part.starts_with(query));
        (!starts, name)
    });
    found.into_iter().cloned().collect()
}

/// "recién", "hace 5 min", "hace 3 h", "ayer", "hace 4 días".
pub fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => say("recién"),
        60..3600 => say(&format!("hace {} min", seconds / 60)),
        3600..86_400 => say(&format!("hace {} h", seconds / 3600)),
        86_400..172_800 => say("ayer"),
        _ => say(&format!("hace {} días", seconds / 86_400)),
    }
}

/// 1500 → "1,5 mil", 200000 → "200 mil", 1000000 → "1 M".
pub fn tokens(n: u64) -> String {
    let short = |n: u64, unit: u64| {
        let tenths = n * 10 / unit;
        if tenths >= 100 || tenths % 10 == 0 { format!("{}", tenths / 10) } else { format!("{}{}{}", tenths / 10, if ["en", "zh", "ja", "ko"].iter().any(|l| kravn_say::tag().starts_with(l)) { "." } else { "," }, tenths % 10) }
    };
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}{}", short(n, 1000), say(" mil")),
        _ => format!("{} M", short(n, 1_000_000)),
    }
}

/// "en 5 min", "en 3 h", "en 4 días".
pub fn until(seconds: u64) -> String {
    match seconds {
        0..60 => say("ahora"),
        60..3600 => say(&format!("en {} min", seconds / 60)),
        3600..172_800 => say(&format!("en {} h", seconds / 3600)),
        _ => say(&format!("en {} días", seconds / 86_400)),
    }
}

/// El aviso de lo que se le pasó al modelo: partes separadas, cada una con su encabezado y una lista de nombres.
pub fn context(title: &str, detail: &str) -> Option<(String, String)> {
    let parts: Vec<_> = title.strip_prefix("Contexto: ")?.split(", ").map(say).collect();
    let lists: Vec<_> = detail.split("\n\n").map(|l| l.split_once('\n').map_or(l.into(), |(head, names)| format!("{}\n{names}", say(head)))).collect();
    Some((say(&format!("Contexto: {}", parts.join(", "))), lists.join("\n\n")))
}

/// "Leer /casa/app/lib.rs" → "Leer lib.rs". Solo acorta títulos que terminan en una ruta absoluta.
pub fn short_title(title: &str) -> String {
    let full = |p: &str| p.starts_with('/') || p.get(1..3) == Some(":\\") && p.starts_with(|c: char| c.is_ascii_alphabetic());
    match title.split_once(' ') {
        Some((verb, path)) if full(path) => format!("{verb} {}", path.rsplit(['/', '\\']).next().unwrap_or(path)),
        _ => title.into(),
    }
}

/// "/brag hacé un video" → ("brag", "hacé un video"). Una ruta como `/Users/ana` no es un comando.
pub fn command(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('/')?;
    let (name, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let valid = name.starts_with(char::is_alphabetic) && name.chars().all(|c| c.is_alphanumeric() || "-_:.".contains(c));
    valid.then_some((name, rest.trim()))
}

/// El comando con el que empieza el mensaje, si existe.
pub fn invoked(all: &[Command], text: &str) -> Option<Command> {
    let name = text.strip_prefix('/')?.split_whitespace().next()?;
    all.iter().find(|c| c.name == name).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accounts_that_cost_money_are_paid() {
        use kravn_protocol::Account;
        let model = |id: &str| ModelInfo { provider: ProviderId::Ollama, id: id.into(), label: String::new(), tools: true, images: false, efforts: vec![], default_effort: None, ultracode: false, small: false };
        let of = |provider, available, signed: Option<bool>, models| ProviderStatus { provider, available, reason: None, models, commands: vec![], account: signed.map(|signed| Account { signed, expires: None }) };
        let local = of(ProviderId::Ollama, true, Some(true), vec![model("qwen")]);
        let all = [local.clone(), of(ProviderId::Antigravity, true, Some(true), vec![]), of(ProviderId::Codex, false, None, vec![]), of(ProviderId::Claude, false, Some(false), vec![])];
        assert_eq!(paid(&all, &[]), [(ProviderId::Claude, false), (ProviderId::Antigravity, true)]);
        assert_eq!(paid(&[local.clone()], &[ProviderId::Ollama]), [(ProviderId::Ollama, true)]);
        assert_eq!(paid(&[of(ProviderId::Ollama, true, Some(true), vec![model("glm:cloud")])], &[]), [(ProviderId::Ollama, true)]);
        assert_eq!(paid(&[local], &[]), []);
    }

    #[test]
    fn times_are_readable() {
        assert_eq!([5, 125, 7300, 90_000, 400_000].map(ago), ["recién", "hace 2 min", "hace 2 h", "ayer", "hace 4 días"]);
    }

    #[test]
    fn amounts_are_short() {
        assert_eq!([950, 1500, 87_000, 200_000, 1_000_000].map(tokens), ["950", "1,5 mil", "87 mil", "200 mil", "1 M"]);
        assert_eq!([30, 600, 7300, 400_000].map(until), ["ahora", "en 10 min", "en 2 h", "en 4 días"]);
    }

    fn c(name: &str) -> Command {
        Command { name: name.into(), description: String::new(), hint: String::new(), path: None, source: String::new(), inject: false, workflow: false }
    }

    #[test]
    fn slash_only_at_start_and_before_space() {
        assert_eq!(trigger("/ini"), Some(Trigger::Command("ini".into())));
        assert_eq!(trigger("/init algo"), None);
        assert_eq!(trigger("ver /ini"), None);
    }

    #[test]
    fn at_works_after_accents_and_not_in_emails() {
        assert_eq!(trigger("mirá ñ @src/lo"), Some(Trigger::File("src/lo".into(), 9)));
        assert_eq!(trigger("ana@mail.com"), None);
    }

    #[test]
    fn titles_show_the_file_name() {
        assert_eq!(short_title("Leer /casa/mi app/lib.rs"), "Leer lib.rs");
        assert_eq!(short_title("Ejecutar comando"), "Ejecutar comando");
    }

    #[test]
    fn slash_alone_shows_everything() {
        let all: Vec<Command> = (0..400).map(|i| c(&format!("skill-{i}"))).collect();
        assert_eq!(matching(&all, "").len(), 400);
        let names: Vec<String> = matching(&[c("replan"), c("super:plan")], "plan").into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["super:plan", "replan"]);
    }

    #[test]
    fn commands_are_told_apart_from_paths() {
        assert_eq!(command("/super:plan  hacé\nesto"), Some(("super:plan", "hacé\nesto")));
        assert_eq!(command("/compact"), Some(("compact", "")));
        assert_eq!((command("/Users/ana/x mirá"), command("/ hola"), command("hola /x")), (None, None, None));
    }

    #[test]
    fn other_tools_are_injected_and_own_ones_win() {
        use kravn_protocol::ProviderId::*;
        let with = |name: &str, path: Option<&str>| Command { path: path.map(Into::into), ..c(name) };
        let status = |provider, commands| ProviderStatus { provider, available: true, reason: None, models: vec![], commands, account: None };
        let providers = [
            status(Claude, vec![with("compact", None), with("slop", Some("/c")), with("super:plan", Some("/p"))]),
            status(Codex, vec![with("slop", Some("/x")), with("pdf", Some("/pdf"))]),
        ];
        let disk = [with("slop", Some("/d")), with("agy", Some("/a"))];
        let model = |provider, tools| ModelInfo { provider, id: String::new(), label: String::new(), tools, images: false, efforts: vec![], default_effort: None, ultracode: false, small: false };
        let list = |m: &ModelInfo| catalog(Some(m), &providers, &disk).into_iter().map(|c| (c.name, c.inject)).collect::<Vec<_>>();
        let own = |n: &str, i| (n.to_string(), i);
        assert_eq!(list(&model(Codex, true)), [own("slop", false), own("pdf", false), own("super:plan", true), own("agy", true)]);
        // Un modelo de solo chat no conoce ninguna: se le entregan todas.
        assert_eq!(list(&model(Ollama, false)), [own("slop", true), own("super:plan", true), own("pdf", true), own("agy", true)]);
    }

    #[test]
    fn prefix_matches_go_first() {
        let names: Vec<String> = matching(&[c("reinit"), c("init")], "init").into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["init", "reinit"]);
        assert_eq!(invoked(&[c("init")], "/init ya").unwrap().name, "init");
    }
}
