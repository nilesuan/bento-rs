//! Requests to the binary over TCP, shared by the tests that run it.

use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    time::Instant,
};

/// A port that nothing listens on, as far as anyone can tell before using
/// it.
pub fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port()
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
