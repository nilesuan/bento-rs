//! A small connection pooler, to show what the server does behind one
//! (ADR 0125): CI runs no PgBouncer. It knows as much of Postgres's protocol
//! as the statements of [`lending`](crate::database::lending) take, and the
//! one by which a connection limits its waits as it opens (ADR 0247), answers
//! them itself, and hangs up on any other statement. On that last one, it
//! hangs up where it keeps its clients' statements apart, since it may lend
//! its connections for one transaction at a time then: the next client would
//! get what it sets.

use std::{
    collections::HashMap,
    future, io,
    sync::{Arc, Mutex},
};

use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};

/// Which of its connections to Postgres the pooler lends for a round trip, by
/// the client's number and the round trip's, both from 0. On [`SERIALIZABLE`],
/// transactions run at that isolation level by default. On [`LIMITED`],
/// statements wait 2 seconds at most for a lock. From [`OTHERS`] on,
/// they are those of another pooler at the same address, which passes names
/// on. From [`USED`] on, they already ran a statement of someone else's. On
/// [`TAKES_A_VALUE`], [`NO_ROW`] and [`NO_TEXT`], someone else's has every
/// name: one that takes a value, one that answers no row, and one whose
/// answer is no text. After a statement ran on [`GONE`], the pooler resets the
/// client's connection. With [`GIVES_UP`], it ends it with an error of its
/// own, as PgBouncer does with a client that waited too long, and
/// [`NONE_LEFT`] has the client wait for good.
pub type Lend = fn(usize, usize) -> usize;

pub const SERIALIZABLE: usize = 40;
pub const LIMITED: usize = 41;
pub const OTHERS: usize = 50;
pub const USED: usize = 100;
pub const TAKES_A_VALUE: usize = 1000;
pub const NO_ROW: usize = 1001;
pub const NO_TEXT: usize = 1002;
pub const GONE: usize = 1003;
pub const GIVES_UP: usize = 1004;
pub const NONE_LEFT: usize = usize::MAX;

/// What the pooler does with the names of its clients' statements.
#[derive(Debug, Clone, Copy)]
pub enum Names {
    /// As they are, so that two clients' statements can have one name.
    PassedOn,
    /// With the same words after each, so that they still can.
    AddedTo,
    /// Names of the pooler's own, but one for the statements of every client,
    /// so that they still can.
    Shared,
    /// None has a name, so that each takes the place of the one before it.
    TakenAway,
    /// Each client's statements get names of the pooler's own.
    KeptApart,
}

/// Starts a pooler, which runs for as long as the runtime, and returns its
/// URL.
pub async fn pooler(lend: Lend, names: Names) -> String {
    let server = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    let address = server.local_addr().expect("the pooler's address");
    tokio::spawn(async move {
        let postgres = Arc::new(Mutex::new(Postgres::default()));
        let mut number = 0;
        loop {
            let (client, _) = server.accept().await.expect("a client");
            tokio::spawn(serve(client, number, lend, names, Arc::clone(&postgres)));
            number += 1;
        }
    });
    format!("postgres://bento@{address}/app?sslmode=disable")
}

/// What Postgres would keep, for each connection of the pooler's.
#[derive(Default)]
struct Postgres {
    round_trips: usize,
    /// How many statements each connection ran.
    ran: HashMap<usize, usize>,
    /// The mark of each statement, by who tells its name from others alike,
    /// a connection or a client, and the name.
    statements: HashMap<(usize, Vec<u8>), Vec<u8>>,
}

async fn serve(
    mut client: TcpStream,
    number: usize,
    lend: Lend,
    names: Names,
    postgres: Arc<Mutex<Postgres>>,
) -> io::Result<()> {
    const READY: &[u8] = b"Z\0\0\0\x05I";
    let mut startup = vec![0; client.read_u32().await? as usize - 4];
    client.read_exact(&mut startup).await?;
    client.write_all(b"R\0\0\0\x08\0\0\0\0").await?;
    client.write_all(READY).await?;

    let (mut answers, mut lent, mut failed) = (Vec::new(), None, false);
    // The mark of the statement that ran last, and its name.
    let mut statement = None;
    loop {
        let kind = client.read_u8().await?;
        let mut message = vec![0; client.read_u32().await? as usize - 4];
        client.read_exact(&mut message).await?;
        // Terminate: the client leaves.
        if kind == b'X' {
            return Ok(());
        }
        // A query in one message: a round trip of its own.
        if kind == b'Q' {
            let sets = message.windows(12).any(|words| words == b"lock_timeout");
            if !sets || matches!(names, Names::KeptApart) {
                return Ok(());
            }
            client.write_all(b"C\0\0\0\x0dSELECT 1\0").await?;
            client.write_all(READY).await?;
            continue;
        }
        // Sync ends the round trip.
        if kind == b'S' {
            answers.extend(READY);
            client.write_all(&answers).await?;
            if lent == Some(GONE) && statement.is_some() {
                return client.set_zero_linger();
            }
            answers.clear();
            (lent, failed) = (None, false);
            continue;
        }
        let on = *lent.get_or_insert_with(|| {
            let mut postgres = postgres.lock().expect("no other client panicked");
            postgres.round_trips += 1;
            lend(number, postgres.round_trips - 1)
        });
        match on {
            NONE_LEFT => return future::pending().await,
            GIVES_UP => {
                let error = b"E\0\0\0\x27SFATAL\0C08P01\0Mquery_wait_timeout\0\0";
                return client.write_all(error).await;
            }
            _ => {}
        }
        let names = match on {
            OTHERS..USED => Names::PassedOn,
            _ => names,
        };
        let mut postgres = postgres.lock().expect("no other client panicked");
        let named = |name: &[u8]| match names {
            Names::PassedOn | Names::AddedTo | Names::Shared => (on, name.to_vec()),
            Names::TakenAway => (on, Vec::new()),
            Names::KeptApart => (number, name.to_vec()),
        };
        let words: Vec<&[u8]> = message.split(|byte| *byte == 0).collect();
        let answer: Result<&[u8], &[u8]> = match kind {
            _ if failed => Ok(b""),
            // Parse: a statement's name, then its text, which has its mark, a
            // UUID, after a quote.
            b'P' => {
                let mut parts = words[1].split(|byte| matches!(byte, b'\'' | b'|'));
                let Some(mark) = parts.find(|part| part.len() == 36) else {
                    return Ok(());
                };
                let name = named(words[0]);
                if !name.1.is_empty() && postgres.statements.contains_key(&name) {
                    Err(b"42P05")
                } else {
                    postgres.statements.insert(name, mark.to_vec());
                    Ok(b"1\0\0\0\x04")
                }
            }
            b'B' if on == TAKES_A_VALUE => Err(b"08P01"),
            b'B' if matches!(on, NO_ROW | NO_TEXT) => Ok(b"2\0\0\0\x04"),
            b'E' if on == NO_ROW => Ok(b"C\0\0\0\x0dSELECT 0\0"),
            b'E' if on == NO_TEXT => {
                Ok(b"D\0\0\0\x0b\0\x01\0\0\0\x01\xffC\0\0\0\x0dSELECT 1\0")
            }
            // Describe: no parameter, and a column `n`, a text.
            b'D' => Ok(b"t\0\0\0\x06\0\0T\0\0\0\x1a\0\x01n\0\0\0\0\0\0\0\0\0\0\x19\xff\xff\xff\xff\xff\xff\0\0"),
            // Bind: a portal, then a statement's name.
            b'B' => match postgres.statements.get(&named(words[1])) {
                None => Err(b"26000"),
                Some(mark) => {
                    let name = match names {
                        Names::PassedOn => words[1].to_vec(),
                        Names::AddedTo => [words[1], b"_added"].concat(),
                        Names::Shared => b"pooler_1".to_vec(),
                        Names::TakenAway => Vec::new(),
                        Names::KeptApart => format!("pooler_{number}").into_bytes(),
                    };
                    statement = Some((mark.clone(), name));
                    *postgres.ran.entry(on).or_insert((on >= USED).into()) += 1;
                    Ok(b"2\0\0\0\x04")
                }
            },
            // Execute: one row, of one value. A session lists no statement
            // without a name, nor how often one ran.
            b'E' => {
                let Some((mark, name)) = &statement else {
                    return Ok(());
                };
                let ran = match (names, postgres.ran.get(&on)) {
                    (Names::TakenAway, _) | (_, None) => String::new(),
                    (_, Some(ran)) => ran.to_string(),
                };
                let level: &[u8] = match on {
                    SERIALIZABLE => b"serializable",
                    _ => b"read committed",
                };
                let lock_timeout: &[u8] = match on {
                    LIMITED => b"2s",
                    _ => b"0",
                };
                let value = [mark, ran.as_bytes(), level, lock_timeout, name].join(&b'|');
                let length = u32::try_from(value.len()).expect("a short answer");
                answers.push(b'D');
                answers.extend((length + 10).to_be_bytes());
                answers.extend(b"\0\x01");
                answers.extend(length.to_be_bytes());
                answers.extend(value);
                Ok(b"C\0\0\0\x0dSELECT 1\0")
            }
            // Close.
            b'C' => Ok(b"3\0\0\0\x04"),
            _ => return Ok(()),
        };
        match answer {
            Ok(answer) => answers.extend(answer),
            Err(code) => {
                answers.extend(b"E\0\0\0\x1cSERROR\0C");
                answers.extend(code);
                answers.extend(b"\0Mrefused\0\0");
                failed = true;
            }
        }
    }
}
