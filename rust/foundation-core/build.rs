//! `src/gen/` is generated from schemas/foundation/*.fdn and git-ignored.
fn main() {
    let gen = std::path::Path::new("src/gen/mod.rs");
    println!("cargo:rerun-if-changed=src/gen/mod.rs");
    if !gen.exists() {
        panic!("src/gen/mod.rs is missing: run `scripts/generate.sh foundation-rs` from the repo root");
    }
}
