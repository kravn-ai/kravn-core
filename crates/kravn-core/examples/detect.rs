//! Muestra lo que Kravn detecta en esta máquina.
use kravn_core::detect::{self, Env};

#[tokio::main]
async fn main() {
    let (env, cwd) = (Env::from_system(), std::env::current_dir().unwrap());
    println!("claude: {:?}", detect::find_claude(&env));
    let (a, b, c) = tokio::join!(detect::claude(&env, &cwd), detect::codex(&env, &cwd), detect::antigravity(&env, &cwd));
    for p in [a, b, c] {
        println!("{:?}: {} · {} comandos", p.provider, p.reason.as_deref().unwrap_or("disponible"), p.commands.len());
        for m in p.models {
            println!("   {} · {}{}", m.label, m.efforts.join(" "), if m.ultracode { " + ultracode" } else { "" });
        }
    }
}
