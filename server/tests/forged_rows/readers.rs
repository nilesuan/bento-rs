//! Whoever reads the database, a copy of it, or the logs. Each word below is
//! in something that people give the server, or that is said of them, and is
//! nowhere else. All of the database is looked through, whatever tables and
//! columns it has, so nobody has to think of one that comes later.

use std::{
    collections::BTreeMap,
    io::{self, BufRead as _, BufReader, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    panic::{self, AssertUnwindSafe},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::json;

use crate::world::{Answer, PATIENCE, World};

/// Each word, what it is in, and the columns that hold it where nothing is
/// encrypted, which shows that this is where to look.
const GIVEN: &[(&str, &str, &[&str])] = &[
    (
        "quagmire",
        "an address",
        &["notifications.notifications.recipient", "users.users.email"],
    ),
    ("tamarisk", "a name", &["users.users.name"]),
    (
        "hollyhock",
        "a name since its correction",
        &["users.users.name"],
    ),
    ("marzipan", "a file's name", &["files.files.name"]),
    (
        "Reset your password",
        "an email's subject",
        &["notifications.notifications.subject"],
    ),
    (
        "token=",
        "a link that waits to be sent",
        &["notifications.notifications.body"],
    ),
    (
        "grimalkin",
        "why an email is sent later",
        &["notifications.notifications.last_error"],
    ),
    (
        "basilisk",
        "why an email is never sent",
        &["notifications.notifications.last_error"],
    ),
    (
        SALTMARSH,
        "the address of somebody whose account is gone, while the rest cannot be erased",
        &["jobs.jobs.payload", "jobs.dead_jobs.payload"],
    ),
    (
        UNFINISHED,
        "why that job failed",
        &["jobs.jobs.last_error", "jobs.dead_jobs.error"],
    ),
    // What no setting hides.
    ("juniper", "what an admin calls a program", JUNIPER),
];

const SALTMARSH: &str = "saltmarsh";
/// Of a job's error, which says no more. The log says more, and names the row.
const UNFINISHED: &str = "data in orders; the next try erases it";
const JUNIPER: &[&str] = &[
    "identity.service_accounts.name",
    "identity.service_accounts.description",
];

/// The columns that hold one of these words encrypted or not, and why.
const READABLE: &[(&str, &str)] = &[
    (JUNIPER[0], "admins find a program by it, and choose it"),
    (JUNIPER[1], "admins write there what the program is for"),
];

/// What no database holds, encrypted or not.
const NOWHERE: &[(&str, &str)] = &[
    ("larkspur", "a name before its correction"),
    ("marjoram", "the password of everybody who joins"),
    (
        "sassafras",
        "an address without an account, whose password somebody asked to reset",
    ),
];

/// A mail server on this machine. It takes each email, but for those to an
/// address with `busy` or `gone` in it.
struct MailServer {
    port: u16,
    taken: Arc<Mutex<String>>,
}

impl MailServer {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let port = listener.local_addr().expect("its address").port();
        let taken = Arc::new(Mutex::new(String::new()));
        let all = Arc::clone(&taken);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let taken = Arc::clone(&all);
                thread::spawn(move || converse(&client, &taken));
            }
        });
        Self { port, taken }
    }

    /// The token in each link that it was sent.
    fn tokens(&self) -> Vec<String> {
        let taken = self.taken.lock().expect("nothing has failed");
        // As emails break long lines, and write the sign for it.
        let taken = taken.replace("=\n", "").replace("=3D", "=");
        let links = taken.split("token=").skip(1);
        let ends = |end: char| !end.is_ascii_alphanumeric() && !"-_".contains(end);
        links
            .map(|link| link.split(ends).next().unwrap_or_default().to_owned())
            .collect()
    }
}

fn converse(mut client: &TcpStream, taken: &Mutex<String>) -> io::Result<()> {
    let mut lines = BufReader::new(client.try_clone()?).lines();
    write!(client, "220 mail.example ESMTP\r\n")?;
    while let Some(line) = lines.next().transpose()? {
        let verb = line.split([' ', ':']).next().unwrap_or_default();
        let to = line.split(['<', '>']).nth(1).unwrap_or_default();
        let reply = match verb.to_ascii_uppercase().as_str() {
            "RCPT" if to.contains("busy") => format!("451 4.2.1 The grimalkin of {to} sleeps"),
            "RCPT" if to.contains("gone") => format!("550 5.1.1 A basilisk ate {to}"),
            "DATA" => {
                write!(client, "354 Go on\r\n")?;
                let text = lines.by_ref().map_while(Result::ok);
                let text: Vec<_> = text.take_while(|line| line != ".").collect();
                *taken.lock().expect("nothing has failed") += &text.join("\n");
                "250 2.0.0 Taken".to_owned()
            }
            "QUIT" => return write!(client, "221 2.0.0 Bye\r\n"),
            _ => "250 mail.example".to_owned(),
        };
        write!(client, "{reply}\r\n")?;
    }
    Ok(())
}

/// The server and a worker, once people have used them: some of the emails
/// and jobs are done, some failed and are tried again, and some have died.
struct Used {
    world: World,
    mail: MailServer,
}

impl Used {
    fn new(test: &str, mode: &str) -> Self {
        let mail = MailServer::start();
        let mut world = World::new(test, mode);
        let url = format!("smtp://127.0.0.1:{}", mail.port);
        world.set("MAIL_SMTP_URL", Some(&url));
        world.set("APP_RUN_WORKERS", Some("false"));
        world.start();
        world.start_worker();
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let api = world.api();
        let join = |email: &str, name: &str| -> Answer {
            let password = format!("the marjoram of {name}");
            let account = json!({ "email": email, "name": name, "password": password });
            api.post("/auth/sign-up", None, &account).ok(201);
            let account = json!({ "email": email, "password": password });
            api.post("/auth/sign-in", None, &account).ok(200)
        };

        let token = join("Ophelia.Quagmire@example.com", "Ophelia Tamarisk").text("accessToken");
        let upload = "POST /api/v1/files?name=Marzipan.txt";
        api.call(upload, Some(&token), "text/plain", "notes")
            .ok(201);
        for address in ["ophelia.quagmire@example.com", "sassafras@example.com"] {
            let email = json!({ "email": address });
            let asked = api.post("/auth/request-password-reset", None, &email);
            asked.ok(202);
        }
        let bertram = join("bertram@example.com", "Bertram Larkspur").text("userId");
        let correct = ["users", "correct", &bertram, "--name"];
        world.typed(&correct, "Bertram Hollyhock");
        join("busy@example.com", "Perpetua");
        join("gone@example.com", "Rufus");
        let program = json!({ "name": "juniper-reports", "description": "Juniper's reports" });
        let made = api.post("/service-accounts", Some(&ada.token), &program);
        made.ok(201);

        let emails = |status: &str, tried: &str, number: u32| {
            world.wait_until(&format!(
                "SELECT count(*) = {number} FROM notifications.notifications \
                 WHERE status = '{status}' AND {tried}"
            ));
        };
        let failed = "num_nonnulls(last_error, encrypted_last_error) > 0";
        emails("sent", "sent_at IS NOT NULL", 4);
        emails("pending", failed, 1);
        emails("failed", failed, 1);
        world.wait_until("SELECT count(*) = 1 FROM jobs.dead_jobs");

        let leaving = ["cornelius@Saltmarsh.example", "cordelia@Saltmarsh.example"];
        let leaving = leaving.map(|email| join(email, "Somebody").text("userId"));
        delete_in_vain(&world, leaving, &ada.token);
        Self { world, mail }
    }

    /// Where the database holds each of the words that people gave.
    fn found(&self) -> BTreeMap<&'static str, Vec<String>> {
        let words: Vec<_> = GIVEN.iter().map(|(word, ..)| *word).collect();
        self.world.columns_with(&words)
    }

    /// Whoever reads the database has nothing but what is [`READABLE`].
    fn hides_what_people_gave(&self) {
        let mut readable = Vec::new();
        for (word, columns) in self.found() {
            for column in columns {
                let why = READABLE.iter().any(|(listed, _)| *listed == column);
                assert!(
                    why,
                    "{column} holds {word}, which nobody has given a reason for"
                );
                readable.push(column);
            }
        }
        let listed: Vec<_> = READABLE.iter().map(|(column, _)| *column).collect();
        assert_eq!(readable, listed, "a reason for each that is there");
    }

    /// Nor do the logs hold any of it, whatever the setting, nor what a
    /// command prints, but where it is there to show it.
    fn says_nothing_of_anyone(&self) {
        let logged = self.world.logged();
        for (process, says) in [
            ("server", "identity:CreateServiceAccount"),
            ("worker", "users:EraseUserData"),
            ("command", "users:CorrectUser"),
            ("command, beside its log", "has the new name"),
        ] {
            assert!(logged.contains(says), "what the {process} says: {logged}");
        }
        let logged = logged.to_lowercase();
        let given = GIVEN.iter().map(|(word, what, _)| (*word, *what));
        // It is there for who runs the server, and says nothing of anyone.
        let given = given.filter(|(word, _)| *word != UNFINISHED);
        for (word, what) in given.chain(NOWHERE.iter().copied()) {
            let line = logged
                .lines()
                .find(|line| line.contains(&word.to_lowercase()));
            assert_eq!(line, None, "{what}");
        }
    }

    /// What the commands tell an operator that are there to say whom something
    /// is about: somebody's account and their emails, those that failed, and
    /// a dead job about somebody whose account is gone.
    fn shows_whom_it_is_asked_for(&self) -> String {
        let world = &self.world;
        let address = "ophelia.quagmire@example.com";
        let found = world.typed(&["users", "find"], address);
        let (id, _) = found.split_once('\t').expect("her id");
        let dead = "SELECT id::text FROM jobs.dead_jobs WHERE kind = 'users:EraseUserData'";
        let shown = [
            world.done(&["users", "find", id]),
            world.typed(&["emails", "list"], address),
            world.done(&["emails", "list", "--failing"]),
            world.done(&["dead-jobs", "show", &world.read(dead)]),
        ];
        let shown = shown.concat().to_lowercase();
        for word in [
            "quagmire",
            "tamarisk",
            "reset your password",
            "grimalkin",
            "basilisk",
            SALTMARSH,
        ] {
            assert!(shown.contains(word), "{word}: {shown}");
        }
        shown
    }

    /// And neither holds what only its owner knows, nor does anything that a
    /// command prints.
    fn says_and_keeps_no_secret(&self) {
        for args in [
            &["admins"][..],
            &["dead-jobs", "list"],
            &["keys", "check"],
            &["keys", "list"],
            &["migrations"],
        ] {
            self.world.done(args);
        }
        let shown = self.shows_whom_it_is_asked_for();
        self.says_nothing_of_anyone();
        let said = self.world.logged().to_lowercase() + &shown;
        let tokens = self.mail.tokens();
        // More, where an email left before its account did.
        assert!(tokens.len() >= 4, "a link in each email: {tokens:?}");
        let words = NOWHERE.iter().map(|(word, _)| *word);
        let words: Vec<_> = words.chain(tokens.iter().map(String::as_str)).collect();
        for (word, columns) in self.world.columns_with(&words) {
            assert!(!said.contains(&word.to_lowercase()), "{word}");
            assert_eq!(columns, Vec::<String>::new(), "{word}");
        }
        let confirms = |token: &String| {
            let link = json!({ "token": token });
            let confirmed = self.world.api().post("/auth/verify-email", None, &link);
            confirmed.status == 204
        };
        assert!(tokens.iter().any(confirms), "they are what the links hold");
    }

    /// Lets the jobs that failed go on, and waits until there are none. Then
    /// nothing is left of the accounts that were deleted.
    fn erases_the_rest(&self) {
        let world = &self.world;
        world.sql("DROP FUNCTION public.refuse CASCADE");
        let dead = "SELECT id::text FROM jobs.dead_jobs WHERE kind = 'users:EraseUserData'";
        world.done(&["dead-jobs", "retry", &world.read(dead)]);
        // The last pass of each comes more than a minute later, by itself.
        let waits = "kind = 'users:EraseUserData' AND lease IS NULL AND run_at > now()";
        let due = format!("UPDATE jobs.jobs SET run_at = now() WHERE {waits}");
        let left = "SELECT count(*)::text FROM jobs.jobs WHERE kind = 'users:EraseUserData'";
        let deadline = Instant::now() + PATIENCE;
        while world.read(left) != "0" {
            assert!(Instant::now() < deadline, "{}", world.logged());
            world.sql(&due);
            thread::sleep(Duration::from_millis(100));
        }
        for (word, columns) in world.columns_with(&[SALTMARSH, UNFINISHED]) {
            assert_eq!(columns, Vec::<String>::new(), "{word}");
        }
    }
}

/// Deletes two accounts, in a database that keeps the jobs from erasing the
/// rest: one job waits for its next try, and one dies.
fn delete_in_vain(world: &World, accounts: [String; 2], admin: &str) {
    world.sql(
        "CREATE FUNCTION public.refuse() RETURNS trigger LANGUAGE plpgsql \
             AS $$ BEGIN RAISE EXCEPTION 'not now'; END $$; \
         CREATE TRIGGER refuse BEFORE DELETE ON orders.orders \
             EXECUTE FUNCTION public.refuse();",
    );
    for id in accounts {
        let deleted = world.api().delete(&format!("/users/{id}"), admin);
        assert!((200..300).contains(&deleted.status), "{deleted:?}");
    }
    let refused = "FROM jobs.jobs WHERE kind = 'users:EraseUserData' AND lease IS NULL \
                   AND num_nonnulls(last_error, encrypted_last_error) > 0";
    world.wait_until(&format!("SELECT count(*) = 2 {refused}"));
    // As if it had been tried for the last time but one.
    world.sql(&format!(
        "UPDATE jobs.jobs SET attempts = 1000, run_at = now() WHERE id = (SELECT id {refused} LIMIT 1)"
    ));
    let dead = "SELECT count(*) = 1 FROM jobs.dead_jobs WHERE kind = 'users:EraseUserData'";
    world.wait_until(dead);
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn whoever_reads_the_database_and_the_logs_learns_nothing_of_anyone() {
        let mut used = Used::new("readers_on", "on");

        used.hides_what_people_gave();
        used.says_and_keeps_no_secret();
        used.erases_the_rest();
        used.says_nothing_of_anyone();

        // A table that comes later is looked through too, whatever way it
        // keeps a word.
        used.world.sql(
            "CREATE SCHEMA later; \
             CREATE DOMAIN later.photo AS BYTEA; \
             CREATE TABLE later.notes (note JSONB, tags TEXT[], photo BYTEA, photos BYTEA[], \
                                       cover later.photo, covers later.photo[]); \
             INSERT INTO later.notes VALUES ('{\"by\": \"QUAGMIRE\"}', '{quagmire}', \
                 'Of Quagmire', ARRAY['', 'QuagMire'::bytea], 'by QUAGMIRE', \
                 ARRAY['quagmire'::later.photo])",
        );
        assert_eq!(
            used.world.columns_with(&["quagmire"])["quagmire"],
            ["note", "tags", "photo", "photos", "cover", "covers"]
                .map(|column| format!("later.notes.{column}"))
        );
        // One that would hide a word from the test is no reason to pass it.
        used.world
            .sql("ALTER TABLE later.notes ADD words TSVECTOR DEFAULT to_tsvector('Quagmire')");
        let looked = AssertUnwindSafe(|| used.world.columns_with(&["quagmire"]));
        let refused = panic::catch_unwind(looked).expect_err("it cannot tell");
        let refused = refused.downcast::<String>().expect("why");
        assert!(
            refused.starts_with("later.notes.words holds tsvector"),
            "{refused}"
        );

        // And so is what a process says beside its log, as when it ends.
        used.world.set("APP_ENCRYPTION", Some("sometimes"));
        used.world.start_worker();
        let deadline = Instant::now() + PATIENCE;
        let why = "invalid value for APP_ENCRYPTION";
        while !used.world.logged().contains(why) {
            assert!(Instant::now() < deadline, "nobody hears why it ends");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// So the test above looks where these are. And nothing of them is left
    /// behind once a database comes from `off` to `on`.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn without_encryption_each_of_them_is_there_until_the_keys_change() {
        let mut used = Used::new("readers_off", "off");

        let found = used.found();
        for (word, what, columns) in GIVEN {
            let mut columns: Vec<_> = columns.iter().map(ToString::to_string).collect();
            let mut found = found[word].clone();
            columns.sort_unstable();
            found.sort_unstable();
            assert_eq!(found, columns, "{what}");
        }
        used.says_and_keeps_no_secret();

        for mode in ["both", "on"] {
            used.world.set("APP_ENCRYPTION", Some(mode));
            used.world.start();
            used.world.start_worker();
            used.world.done(&["keys", "rotate", "--all"]);
        }
        used.hides_what_people_gave();
        used.erases_the_rest();
        used.says_nothing_of_anyone();
    }
}
