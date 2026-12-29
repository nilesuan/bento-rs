//! `cargo xtask <command>`. Run it without a command for the list.

fn main() -> std::process::ExitCode {
    checks::main()
}
