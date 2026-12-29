//! Anota cuándo se compiló: entre dos agentes, atiende el más nuevo.
fn main() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    println!("cargo:rustc-env=KRAVN_BUILD={now}");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../kravn-protocol/src");
}
