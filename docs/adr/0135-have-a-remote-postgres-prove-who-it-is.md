# 0135. Have a Postgres server on another machine prove who it is, unless something says otherwise

- Status: accepted
- Date: 2026-12-25
- Amends [0012](0012-module-resources.md)

## Context

A database URL without `sslmode` took the default of sqlx, `prefer`: TLS where the server offers it, with any certificate, and no TLS where it does not. So whoever could pose as the server, from the network between the two or through its name's DNS, could ask for the password, and get it. On 2026-12-25, a program that posed as Postgres did, twice, with `bento migrate` of `d3aa5fb`. Once it said that it has no TLS, and once it took TLS with a certificate that it had made itself. Each time it then asked for the password in clear, as Postgres's protocol allows, and could read it.

The threat model listed `sslmode=verify-full` among what each project adds before it faces the internet, and nothing told one that had not. #146 had each command refuse an SMTP or a RabbitMQ URL that sends a password in clear to another machine, and warn of such a cache URL, and left Postgres as it was. Bento's other clients, for HTTP, S3, SMTP, RabbitMQ and Redis, check the certificate of whatever they reach over TLS.

Alternatives:

- **Warn as a command starts, as of a cache URL.** By then the password may have gone. The cache's client gets only a warning because it cannot trust an authority of the project's own. sqlx can, with `sslrootcert`.
- **Check the certificate, but go on in clear with a server that offers no TLS.** Whoever is on the way says that there is none.
- **Stop at every URL to another machine that names no `sslmode`,** without a connection. Where a public authority signed the server's certificate, nothing needs to be named.
- **Trust private addresses, and names without a dot,** as those of containers are. Whatever else runs on that network can pose as the server too. Whoever runs it can tell whether that matters, and the server cannot.
- **Ask it of every server, on this machine too.** The Postgres of `docker-compose.yml` has no TLS, and nobody is on the way to it.

## Decision

- **`platform::database::pool` connects with `verify-full` to a server on another machine,** where neither the URL's `sslmode` nor `PGSSLMODE` names a mode: over TLS alone, with a certificate for the name in the URL, signed by a public authority or by one in the file that `sslrootcert` names. Until the server has shown it, nothing is sent, not even the user's name.
- **A mode that one of the two names stands,** a weaker one too: it is the word of whoever runs the server.
- **This machine is a Unix socket, `localhost` or a loopback address,** as for the other URLs since #146, unless `hostaddr` or `PGHOSTADDR` gives another machine's address. A container's name and a private address are another machine.
- **Every command that connects to a database stops where that proof is missing,** with an error that names the variable and what was wrong, and says what to add to the URL: `sslmode=verify-full&sslrootcert=<file>` for an authority of the project's own, or, on a network that it trusts with the password and the data, `sslmode=require` for a certificate that cannot be checked, and `sslmode=disable` for a server without TLS.

## Consequences

- **Breaking,** for a deployment whose database URL names no `sslmode`, where the server has no TLS, as a Postgres container has none by default, or a certificate that no public authority signed, as [Amazon RDS](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/PostgreSQL.Concepts.General.SSL.html) has. It adds one of the three before it upgrades. `migrate`, with which a rollout begins, stops first, before anything changes.
- **rustls, which sqlx uses, asks more of a certificate than `psql` does,** with the same `sslrootcert`. The server's name must be among its `subjectAltName`s, not in its `CN` alone, and a certificate that is an authority's own is refused, as one that signed itself often is: `openssl req -x509` marks it `CA:TRUE`. One that signed itself with `CA:FALSE` passes.
- **Only `verify-full` proves who the server is.** In sqlx 0.9.1, `verify-ca` takes a certificate for any name, from any public authority too; `require` takes any certificate, with `sslrootcert` too, where `psql` would check it; `prefer` also goes on in clear; and `allow` always does. Nothing warns of one of these where the URL names it.
- `psql` and `pg_dump`, given the same URL, keep their own default, `prefer`. A URL that names `sslmode=verify-full` and `sslrootcert` holds for them too.
