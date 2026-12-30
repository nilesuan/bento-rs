//! How the program's connections are encrypted.

use testing::tls;

/// Whoever records a connection to Postgres today can read it once a quantum
/// computer can undo its key exchange, which gave both sides the key. So the
/// program asks first for one that no quantum computer is known to undo. This
/// test is the program's, since any crate that it is built with can change
/// what it asks for, and the failure says how.
#[tokio::test]
async fn postgres_is_asked_first_for_a_post_quantum_key_exchange() {
    tls::check_postgres_key_exchange().await;
}
