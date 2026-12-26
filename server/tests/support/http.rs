//! Requests to the binary over TCP, shared by the tests that run it.

use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process,
    sync::{
        LazyLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Instant,
};

/// A port that nothing listens on, for a program under test to listen on, or
/// to find nothing at. Each call returns another one.
///
/// The system would pick one, for port 0, but once that is let go it may pick
/// it again, for another test's listener, before the program listens on it.
/// It picks from 32768 up on Linux, and from 49152 up on macOS: these ports
/// are below, so only what asks for one by its number gets it. Two processes
/// begin at different ones, 97 apart if their ids are neighbours, so that two
/// runs at once seldom use the same.
pub fn free_port() -> u16 {
    const FIRST: u32 = 20_000;
    const PORTS: u32 = 10_000;
    static NEXT: LazyLock<AtomicU32> =
        LazyLock::new(|| AtomicU32::new(process::id().wrapping_mul(97)));
    (0..PORTS)
        .map(|_| FIRST + NEXT.fetch_add(1, Ordering::Relaxed) % PORTS)
        .map(|port| u16::try_from(port).expect("below 30,000"))
        .find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
        .expect("a free port")
}

/// `GET path` on the server: its status code, or `None` while it does not
/// answer before `deadline`. Reads only the status line, so that a server
/// that keeps the connection open cannot hold the test.
pub fn get(port: u16, path: &str, deadline: Instant) -> Option<u16> {
    send(port, &format!("GET {path}"), "", "", deadline)
}

/// As [`get`], for `request`, a method and a path, with `headers`, each
/// ending in `\r\n`, and `body`.
pub fn send(port: u16, request: &str, headers: &str, body: &str, deadline: Instant) -> Option<u16> {
    let left = deadline.checked_duration_since(Instant::now())?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, left).ok()?;
    let left = deadline.checked_duration_since(Instant::now())?;
    stream.set_read_timeout(Some(left)).ok()?;
    stream.set_write_timeout(Some(left)).ok()?;
    write!(
        stream,
        "{request} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
         content-length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut status_line = String::new();
    BufReader::new(stream).read_line(&mut status_line).ok()?;
    status_line.split_whitespace().nth(1)?.parse().ok()
}
