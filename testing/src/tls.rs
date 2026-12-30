//! How the program's connections are encrypted, as their first message says.

use std::{io, num::NonZeroU32};

use platform::database;
use rustls::{NamedGroup, server::Acceptor};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

/// Fails unless the program asks Postgres first for a post-quantum key
/// exchange: one that no quantum computer is known to undo. With another,
/// whoever records a connection today can read it once there is a quantum
/// computer that can ([ADR 0213]).
///
/// What it asks for depends on every crate that it is built with. sqlx has
/// the cryptography that any of them asks it for, and where that is ring's
/// and aws-lc-rs's both, it takes ring's, which has no such key exchange.
/// The program works on as before, and nothing warns of it.
///
/// [ADR 0213]: ../../docs/adr/0213-ask-postgres-for-a-post-quantum-key-exchange.md
pub async fn check_postgres_key_exchange() {
    if let Some(refusal) = refusal(&asked_of_postgres().await) {
        panic!("{refusal}");
    }
}

/// Why the program may not ask for these key exchanges, in this order, if it
/// may not.
fn refusal(asked: &[NamedGroup]) -> Option<String> {
    let is_post_quantum = |group: &NamedGroup| {
        matches!(
            *group,
            NamedGroup::X25519MLKEM768
                | NamedGroup::secp256r1MLKEM768
                | NamedGroup::MLKEM512
                | NamedGroup::MLKEM768
                | NamedGroup::MLKEM1024
        )
    };
    (!asked.first().is_some_and(is_post_quantum)).then(|| {
        format!(
            "the program asks Postgres for the key exchanges {asked:?}, and the first is no \
             post-quantum one: whoever records a connection today could read it with a quantum \
             computer. sqlx asks for others where any crate of the program wants its feature \
             `tls-rustls`, one with `ring` in its name, or `tls-native-tls`. `cargo tree --edges \
             features --invert sqlx --depth 2` shows which crate does: have it want the one with \
             `aws-lc-rs` in its name instead"
        )
    })
}

/// The key exchanges that the program asks Postgres for, the one that it
/// wants most first: read by a server that poses as Postgres, and says no
/// more once it has them.
async fn asked_of_postgres() -> Vec<NamedGroup> {
    let server = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = server.local_addr().expect("its address");
    // With TLS, whatever `PGSSLMODE` says where the test runs.
    let url = format!("postgres://program@{address}/database?sslmode=require");
    let pool = database::pool(&url, NonZeroU32::MIN, 0).expect("a pool");

    tokio::select! {
        asked = read_key_exchanges(server) => asked.expect("the start of TLS"),
        connected = pool.acquire() => panic!("the program started no TLS: {connected:?}"),
    }
}

/// Reads the key exchanges that the next client of `server` asks for, in the
/// first message of its TLS.
async fn read_key_exchanges(server: TcpListener) -> io::Result<Vec<NamedGroup>> {
    let (mut client, _) = server.accept().await?;
    // A client of Postgres first asks, in 8 bytes, whether it has TLS.
    client.read_exact(&mut [0; 8]).await?;
    client.write_all(b"S").await?;

    let mut message = Acceptor::default();
    let mut buffer = [0; 4096];
    loop {
        let mut read = match client.read(&mut buffer).await? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            length => &buffer[..length],
        };
        while !read.is_empty() {
            message.read_tls(&mut read)?;
        }
        let whole = message.accept().map_err(|(err, _)| io::Error::other(err))?;
        if let Some(whole) = whole {
            let asked = whole.client_hello().named_groups();
            return Ok(asked.unwrap_or_default().to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup::{MLKEM1024, X25519, X25519MLKEM768, secp256r1, secp384r1};

    use super::*;

    /// A server need not look past the first, for which it gets all that it
    /// needs with the message.
    #[test]
    fn the_first_key_exchange_that_a_program_asks_for_is_a_post_quantum_one() {
        for asked in [
            &[X25519MLKEM768, X25519, secp256r1][..],
            &[MLKEM1024, X25519MLKEM768],
        ] {
            assert_eq!(refusal(asked), None);
        }
        for asked in [
            &[secp384r1, X25519, secp256r1][..], // ring's
            &[X25519, X25519MLKEM768],
            &[],
        ] {
            assert!(refusal(asked).is_some(), "{asked:?}");
        }
    }
}
