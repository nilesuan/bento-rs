//! A mail server on this machine, and what it was sent.

use std::{
    io::{self, BufRead as _, BufReader, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
};

/// What an address has in it that the server refuses, for good.
pub const REFUSED: &str = "refused";

/// Takes each email, but for those to an address that is [`REFUSED`].
#[derive(Debug)]
pub struct MailServer {
    pub port: u16,
    taken: Arc<Mutex<Vec<Email>>>,
}

#[derive(Debug)]
struct Email {
    to: String,
    text: String,
}

impl MailServer {
    pub fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let port = listener.local_addr().expect("its address").port();
        let taken = Arc::new(Mutex::new(Vec::new()));
        let all = Arc::clone(&taken);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let taken = Arc::clone(&all);
                thread::spawn(move || converse(&client, &taken));
            }
        });
        Self { port, taken }
    }

    /// The token of each link to `page` that `address` was sent, in the order
    /// in which they came.
    pub fn links(&self, address: &str, page: &str) -> Vec<String> {
        let taken = self.taken.lock().expect("no thread panicked");
        let links = format!("/{page}#token=");
        let ends = |end: char| !end.is_ascii_alphanumeric() && !"-_".contains(end);
        taken
            .iter()
            .filter(|email| email.to == address)
            .flat_map(|email| email.text.split(&links).skip(1))
            .map(|link| link.split(ends).next().unwrap_or_default().to_owned())
            .collect()
    }
}

fn converse(mut client: &TcpStream, taken: &Mutex<Vec<Email>>) -> io::Result<()> {
    let mut lines = BufReader::new(client.try_clone()?).lines();
    let mut to = String::new();
    write!(client, "220 mail.example ESMTP\r\n")?;
    while let Some(line) = lines.next().transpose()? {
        let verb = line.split([' ', ':']).next().unwrap_or_default();
        let reply = match verb.to_ascii_uppercase().as_str() {
            "RCPT" => {
                line.split(['<', '>'])
                    .nth(1)
                    .unwrap_or_default()
                    .clone_into(&mut to);
                if to.contains(REFUSED) {
                    "550 5.1.1 Nobody has this address"
                } else {
                    "250 2.1.5 Go on"
                }
            }
            "DATA" => {
                write!(client, "354 Go on\r\n")?;
                let text = lines.by_ref().map_while(Result::ok);
                let text: Vec<_> = text.take_while(|line| line != ".").collect();
                // As emails break long lines, and write the sign for it.
                let text = text.join("\n").replace("=\n", "").replace("=3D", "=");
                let to = to.clone();
                taken
                    .lock()
                    .expect("no thread panicked")
                    .push(Email { to, text });
                "250 2.0.0 Taken"
            }
            "QUIT" => return write!(client, "221 2.0.0 Bye\r\n"),
            _ => "250 mail.example",
        };
        write!(client, "{reply}\r\n")?;
    }
    Ok(())
}
