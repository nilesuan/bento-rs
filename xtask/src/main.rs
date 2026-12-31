//! `cargo xtask <command>`: Bento's checks of this project, and its commands
//! that write code. Run it without a command for the list.

fn main() -> std::process::ExitCode {
    checks::main()
}
