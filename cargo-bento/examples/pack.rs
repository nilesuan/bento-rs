//! Packs Bento as crates.io would have it, for a project to be made from:
//! `cargo run --locked -p cargo-bento --example pack -- <folder>`. What it
//! does is in `src/pack.rs`.

fn main() -> std::process::ExitCode {
    command::pack::main()
}
