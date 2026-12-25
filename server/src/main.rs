//! The binary: it runs the program that `lib.rs` puts together, where the
//! tests find it too.

fn main() -> anyhow::Result<()> {
    server::program().run()
}
