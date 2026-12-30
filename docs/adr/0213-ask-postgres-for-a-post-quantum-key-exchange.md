# 0213. Ask Postgres for a post-quantum key exchange, and let no crate take that back

- Status: accepted
- Date: 2026-12-30
- Amends [0011](0011-file-storage.md), [0012](0012-module-resources.md) and [0056](0056-check-every-crates-advisories-and-licences.md)

## Context

As a TLS connection begins, both sides agree on its key, with a key exchange. A large quantum computer could undo the older ones, such as X25519. Nobody has one yet, but whoever records a connection today can keep the recording until somebody does. X25519MLKEM768 adds ML-KEM, which no quantum computer is known to undo, to X25519. A connection has it where both sides do.

On 2026-12-30, for #531, the program connected to listeners that posed as each of the twelve kinds of service that it knows. Eleven times it asked for X25519MLKEM768 first. The connection to Postgres, which carries all that Bento stores, asked for secp384r1, X25519 and secp256r1, and nothing else.

All twelve use rustls, which leaves the cryptography to another library: aws-lc-rs for the eleven, and ring for Postgres ([ADR 0011](0011-file-storage.md)). ring has no post-quantum algorithm, and rustls 0.23.48 deprecates it for that. sqlx decides between the two as it is built, by its features, and Cargo gives it the features that any crate of the program asks for. Where they name both, sqlx takes ring. `tls-rustls`, which sounds as if it named neither, names ring. So one crate that asks for it, a dependency's included, undoes this for every connection to Postgres, and nothing tells: they work as before.

Alternatives:

- **To change sqlx's feature alone.** It holds until the first crate asks for another, and new projects start by adding crates.
- **To read the features from `cargo tree`,** in place of what the program sends. That checks how sqlx decides today, and would go on passing if a later sqlx or rustls decided otherwise.
- **To refuse a server without a post-quantum key exchange,** by a setting. Postgres has one from version 18 on, with OpenSSL 3.5, and only where `ssl_groups` names it, so a database as it comes would be refused. The setting can follow, once services have one by default.
- **To let the program choose between the libraries as it starts,** as it does for the Redis client ([ADR 0012](0012-module-resources.md)). sqlx never asks rustls which one the process has chosen.

## Decision

- **sqlx and lettre use aws-lc-rs, as every other client does.** The root `Cargo.toml` names sqlx's `tls-rustls-aws-lc-rs`, and for lettre `aws-lc-rs`, `tokio1-rustls` and `webpki-roots` in place of `tokio1-rustls-tls`. The authorities that both trust stay the same. ring is no longer in the program.
- **Every program tests what it asks Postgres for.** `testing::tls` poses as Postgres, reads the first message of the program's own pool, and fails unless a post-quantum key exchange comes first. First, since the message brings the client's half of the exchange for that one: a Postgres 18 whose `ssl_groups` began with X25519MLKEM768 still took X25519 from a client that named X25519MLKEM768 second. Bento's own tests call it, and so do those of each project that `cargo bento new` makes, since a project's crates count as much as Bento's.
- **`deny.toml` refuses ring,** here and in new projects. That also names a crate that brings ring where no test runs, and says which one to use instead.
- **Nothing else changes with a server that has no post-quantum key exchange:** the connection takes an older one, as before.

## Consequences

- A connection to Postgres has the post-quantum key exchange once the server is Postgres 18 or later, with OpenSSL 3.5 or later, and has `ssl_groups = 'X25519MLKEM768:X25519:prime256v1'`, which is not its default. [Run the image](../guides/run-the-image.md#2-run-it-with-docker) says how to set it up and check it.
- Nothing shows which key exchange an open connection has: neither `pg_stat_ssl` nor sqlx says.
- The certificates that a database may have stay the same. Of fourteen kinds, tried on 2026-12-30, each that was refused still is: another name's, one that has expired, one of an unknown authority, and the like. One kind more passes, with a key on the curve P-521, which ring does not know.
- The first message of a connection to Postgres grows from 299 to 1,464 bytes, too large for one packet on most networks. A firewall or a proxy that expects it in one could cut the connection. The other clients send as much already, and nothing that was tried did.
- A project whose own crate cannot do without ring makes an exception in `deny.toml`, which names what uses ring itself. Where that is the project's crate, ring stays refused to sqlx. Where the crate has rustls use it, the exception names rustls, which sqlx uses too, and then the test alone watches the connections to Postgres.
- The Redis client still asks rustls for the process's library, and rustls takes the only one that is built in. `choose_crypto_provider` stays, since a project's crate may bring a second one, with which rustls panics unless one is chosen.
- A project that was made before this takes the changes by hand or with `cargo bento update`: [the upgrade guide](../../framework/UPGRADE.md) and the [changelog](../../CHANGELOG.md) say which.
- Signatures are not part of this. A forged one takes a quantum computer at the time of the connection, so they can wait for the services: #531 has what is left.
