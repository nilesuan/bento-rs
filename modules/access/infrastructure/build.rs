// `sqlx::migrate!` embeds the migrations at compile time; rebuild when they
// or the migration settings change.
fn main() {
    println!("cargo::rerun-if-changed=migrations");
    println!("cargo::rerun-if-changed=sqlx.toml");
}
