# 0058. Hold times in the kernel's own types, on the time crate

- Status: accepted
- Date: 2026-12-11

## Context

chrono is unmaintained. RUSTSEC-2026-0543 has no fix, and `deny.toml` ignores it only through 2027-03-09 ([ADR 0056](0056-check-every-crates-advisories-and-licences.md)). chrono runs through the kernel's API, so 35 of the 43 workspace crates use it (#114).

Each time leaves the process as text or bytes that something else reads. Old and new instances share queues and tables during a deploy, so both must read what the other writes:

- REST writes RFC 3339 with `Z`, and GraphQL with `+00:00`, both with the fewest of 0, 3, 6 or 9 fractional digits that hold the time;
- a page's cursor holds seconds and nanoseconds;
- job messages and payloads hold RFC 3339 text;
- a stored policy holds dates, which `parse_date` reads as RFC 3339, as `%Y-%m-%d` or as seconds since 1970, in chrono's years, −262,143 to +262,142;
- Postgres keeps microseconds.

Step 1 of #114 pinned that text and those bytes in tests while chrono still wrote them (#129).

The alternatives (#114):

- **jiff 1.1.1**, which the advisory names first. It brings at least three new crates and a wrapper at every bind and row. Its parser refuses more than nine fractional digits and reads second 60 as 59, and its range ends on 9999-12-30.
- **time 0.3.55**, which other crates already bring into the build, so it adds no package and no licence; sqlx supports it. But it is 0.x, and its next breaking release renames types. sqlx binds its `OffsetDateTime`, which carries an offset. Its default serde is not RFC 3339, and its `Display` differs from chrono's. It reads second 60 only as the last second of a month, in UTC, and its years end at ±9999.
- **The chosen crate's types everywhere.** That is less code, but each serialized field needs an attribute, and the next change of crate touches every crate again.

## Decision

The maintainer chose on 2026-12-11, in a comment on #114:

- **time 0.3.55**, with `default-features = false` and `std`. Not its `large-dates` feature, which reads years up to ±999,999 and, its docs warn, makes parsing ambiguous.
- **The kernel holds a time in its own types**, in [`shared/kernel/src/timestamp.rs`](../../shared/kernel/src/timestamp.rs):
  - `Timestamp`: an instant in UTC, to the nanosecond, from the year −9999 to 9999;
  - `TimeDelta`: a signed span of time.

  They wrap time's `UtcDateTime` and `SignedDuration`, and keep the names of the chrono methods that the code calls. Their serde writes and reads REST's text, so no field needs an attribute.
- **Two adapters sit beside them:**
  - web's [`DateTime`](../../shared/web/src/date_time.rs), the GraphQL scalar of DTO fields. It keeps the scalar's name, chrono's description and `specified_by_url`, so `server/schema.graphql` does not change;
  - platform's `PgTimestamp`, in [`database.rs`](../../shared/platform/src/database.rs), which binds and reads a `timestamptz`.
- **Nothing that leaves the process changes.** These are the seven rules of #114's question 7:
  1. a time is cut to microseconds wherever it was;
  2. a cursor holds the same bytes: the seconds rounded down, and nanoseconds from 0 to 999,999,999;
  3. a policy date is read or refused as chrono did, years past 9999 included;
  4. second 60, at any minute, reads as `:59.999999999`;
  5. a time past ±9999 but in chrono's years reads as `Timestamp::MIN` or `Timestamp::MAX`, which compare with any time before 9999 as chrono's did. A time past chrono's years is refused, as chrono refused it. An addition that overflows saturates at `MAX`, where it saturated at chrono's latest instant;
  6. a job's message and payload are written and read byte for byte;
  7. `request:CurrentTime` keeps its text.
- **Three pull requests:**
  1. the tests that pin the text (#129);
  2. these types, unused;
  3. one that switches every crate, and removes chrono and the advisory's ignore, which completes #114.

## Consequences

- In code, only the kernel's `timestamp.rs` and platform's `database.rs` name the time crate. A later change of crate stays in them.
- A few differences remain. None changes the API's text or what a policy reads, and only the first changes what a queue or a table holds, past the year 9999:
  - **A time that chrono held past ±9999 is held at the edge.** Only a request or job timeout that reaches past the year 9999, nearly 8,000 years from now, pushes the erasure's last pass that far. It then writes `9999-12-31T23:59:59.999999999Z`, where chrono wrote a later date, up to `+262142-12-31T23:59:59.999999999Z`. Each version reads the other's.
  - **`TimeDelta` reaches `i64::MAX` seconds**, where chrono's reached `i64::MAX` milliseconds. The one saturated span that the code passes on, the revocation list's time to live, goes out in milliseconds, and the longest span gives the same number of them as chrono's.
  - **`TimeDelta`'s `Debug` writes ISO 8601**, `PT90.5S`, as its `Display` does. chrono's showed its fields.
- New code uses these types: `web::DateTime` for a DTO field, and `PgTimestamp` at each bind and row. The guides say so once chrono is gone.
- What chrono did stays tested: by step 1's tests, and by those beside each type.
