# 0107. Refuse std's own I/O in inner layers, with an ast-grep rule

- Status: accepted
- Date: 2026-12-23
- Amends [0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md) and [0082](0082-list-the-external-crates-that-inner-layers-may-use.md)

## Context

Rule 2 keeps I/O out of the inner layers: `shared/kernel`, and each module's `contracts`, `domain` and `application`. Since [ADR 0082](0082-list-the-external-crates-that-inner-layers-may-use.md), `cargo xtask architecture` refuses there every external crate that `INNER_CRATES` does not list. It reads a crate's dependencies, and std is not one, so ADR 0082 names std's own I/O among what its check does not read. On `main` at `8eeb730`, on 2026-12-23, a use case of orders that began with `let _ = std::fs::read_to_string("x");` passed clippy with `-D warnings`, its crate's tests, `cargo xtask architecture` and `ast-grep scan`. No inner layer did such I/O: of the modules below, they named only `std::net`, for `IpAddr` and, in a test, `Ipv4Addr`.

Alternatives, the first three from #270:

1. **Do nothing**, and let review keep it out.
2. **An ast-grep rule**, beside the seven of [ADR 0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md), which the Code patterns job runs on every push.
3. **A check in `xtask`, with `syn`.** It would run in `cargo test`, where ast-grep may not be installed, and is more code than a rule.
4. **clippy's `disallowed_methods`, `disallowed_types` and `disallowed_macros`.** They know what each name stands for. But they list functions, types and macros one by one, not modules, and a crate's own `clippy.toml` replaces the root's, as a trial on orders' domain showed, so each of the 23 inner crates would hold a copy of the lists and of the root's settings.

## Decision

- **An eighth rule, [`no-std-io-in-inner-layers`](../../ast-grep/rules/no-std-io-in-inner-layers.yml)**, reads the `src/` of each inner crate, and refuses what does I/O in Rust 1.100.1's std:

  | In | It refuses | It allows |
  | --- | --- | --- |
  | `std::fs`, `std::process`, `std::env`, `std::os` | Everything | |
  | `std::net` | The sockets, `TcpListener`, `TcpStream` and `UdpSocket`, and `ToSocketAddrs`, which looks up a host's addresses | Addresses, such as `IpAddr` |
  | `std::io` | `stdin`, `stdout`, `stderr` and `pipe`, and their types | The rest, which works on what it is given, such as `Error`, `Read` and `Write` |
  | `std::path` | `absolute`, which reads the current directory, and the methods by which a `Path` asks the file system, such as `path.exists()` | A `Path` as a value |
  | std's macros | `print!`, `println!`, `eprint!` and `eprintln!` | `env!`, which reads a variable as the crate compiles |

- **It reads names, not what they stand for**, as each rule of ADR 0067 does, in a macro's arguments and in a `verus!` block too. It misses std, one of these modules or `Path` under another name (`use std as other;`), a module brought in whole (`use std::*;`), and a method of `Path` in a file that does not name `std::path`. Reviews look for those.
- **Tests may do I/O**: what `#[cfg(test)]` marks, such as a `mod tests`, or `#![cfg(test)]` at the top of a file; a file or folder named `tests` or `testing`, since the `#[cfg(test)]` of a module in a file of its own is in the file that declares it; and what is outside `src/`, such as a crate's `tests/` and its fuzz targets. A build script is outside it too: it tells Cargo what to do on standard output.
- **The clock and threads are left to review**, since neither is I/O with a file, a process, a socket, the environment or a stream. clippy already refuses `dbg!`, in every crate.

#270 proposed the second option, and the maintainer had asked for each such choice to take the proposed option.

## Consequences

- An inner layer that reads a file or a variable, starts a process, opens a socket or prints fails the Code patterns job, which names the line and says to define a port. What ADR 0082 says of std's own I/O, that it passes, no longer holds.
- `cargo test` does not run the rule. An author without ast-grep learns of it from CI, or runs it as [`.github/AGENTS.md`](../../.github/AGENTS.md#commands) says.
- The names are a list. A Rust release that adds I/O to one of the modules it reads in part, or a new module that does I/O, needs a line in the rule.
- A project made from the template whose inner layers do I/O through std fails Code patterns once it takes the rule. It moves the I/O behind a port, which an infrastructure crate implements.
