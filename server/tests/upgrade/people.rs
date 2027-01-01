//! People who use the API all day, and keep account of what it told them:
//! what they ordered, uploaded and changed. Whatever they read later, from
//! either release, has to be the same.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use serde_json::{Value, json};

use crate::{
    mail::MailServer,
    requests::{Desk, Failed, Request},
    settings::lost,
};

/// How many of them ask at the same time.
const AT_ONCE: usize = 4;

/// How long there is between two visits to one of these, so that the worker
/// keeps up with the emails that they lead to: this is no test of how much a
/// release can take.
const BETWEEN_VISITS: Duration = Duration::from_millis(200);

/// Of how many visits one is that of somebody new.
const NEW: usize = 8;

/// What they order for, in cents, one after another: from the least to the
/// most that an order may come to.
const TOTALS: [i64; 5] = [1, 250, 9_999, 1_234_567, 2_147_483_647];

/// What they ask for between them, all day.
pub const ASKED: [&str; 17] = [
    "DELETE /api/v1/files/{id}",
    "GET /api/v1/files",
    "GET /api/v1/files/{id}/content",
    "GET /api/v1/orders",
    "GET /api/v1/users/me",
    "POST /api/v1/auth/change-password",
    "POST /api/v1/auth/refresh",
    "POST /api/v1/auth/request-password-reset",
    "POST /api/v1/auth/reset-password",
    "POST /api/v1/auth/sign-in",
    "POST /api/v1/auth/sign-out",
    "POST /api/v1/auth/sign-up",
    "POST /api/v1/auth/verify-email",
    "POST /api/v1/files",
    "POST /api/v1/orders",
    "POST /api/v1/orders/{id}/cancel",
    "POST /api/v1/orders/{id}/reorder",
];

/// Somebody with an account, and all that they know of it.
#[derive(Debug)]
pub struct Person {
    pub id: String,
    pub email: String,
    name: String,
    password: String,
    /// How often they have had a new one, in either way.
    changes: usize,
    pub token: String,
    refresh_token: String,
    /// Whether they have opened a link that came by email.
    verified: bool,
    /// How many links to reset their password they asked for, and how many of
    /// those they have used.
    resets: usize,
    used: usize,
    /// Their orders by id, each as the server last showed it.
    orders: BTreeMap<String, Value>,
    /// Their files, by id.
    pub files: BTreeMap<String, File>,
}

#[derive(Debug)]
pub struct File {
    name: String,
    content: Vec<u8>,
}

type Went = Result<(), Failed>;

impl Person {
    /// Somebody new, at `name`@example.com.
    pub fn sign_up(desk: &Desk, name: &str) -> Result<Self, Failed> {
        let email = format!("{name}@example.com");
        let password = password(name, 0);
        let account = json!({ "email": email, "name": in_full(name), "password": password });
        let session = desk.ask(&Request::anyone("/auth/sign-up", &account), 201)?;
        Ok(Self {
            id: session.text("userId"),
            email,
            name: name.to_owned(),
            password,
            changes: 0,
            token: session.text("accessToken"),
            refresh_token: session.text("refreshToken"),
            verified: false,
            resets: 0,
            used: 0,
            orders: BTreeMap::new(),
            files: BTreeMap::new(),
        })
    }

    /// What they do whenever they come by, in this order: they look at what
    /// there is before they change any of it.
    const VISIT: [fn(&mut Self, &Desk, &MailServer) -> Went; 13] = [
        Self::sign_in,
        Self::see_who_they_are,
        Self::see_their_orders,
        Self::see_their_files,
        Self::verify,
        Self::order,
        Self::order_again,
        Self::cancel,
        Self::upload,
        Self::delete_a_file,
        Self::refresh,
        Self::change_password,
        Self::reset_password,
    ];

    /// Signs out first, unless they have only just joined, and from then on
    /// nobody lets them in with what they had.
    fn sign_in(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let session = json!({ "refreshToken": self.refresh_token });
        desk.ask(&Request::anyone("/auth/sign-out", &session), 204)?;
        self.is_out(desk)?;
        self.start_session(desk)
    }

    pub fn start_session(&mut self, desk: &Desk) -> Went {
        let account = json!({ "email": self.email, "password": self.password });
        let session = desk.ask(&Request::anyone("/auth/sign-in", &account), 200)?;
        let verified = session.json()["emailVerified"] == json!(self.verified);
        if session.text("userId") != self.id || !verified {
            return Err(desk.wrong(&session, "it signed somebody else in, or forgot their link"));
        }
        self.token = session.text("accessToken");
        self.refresh_token = session.text("refreshToken");
        Ok(())
    }

    /// Neither token of theirs lets anybody in any more, at any server.
    pub fn is_out(&self, desk: &Desk) -> Went {
        let session = json!({ "refreshToken": self.refresh_token });
        desk.ask(&Request::anyone("/auth/refresh", &session), 401)?;
        desk.everywhere(&Request::get("/users/me", &self.token), 401)
    }

    fn verify(&mut self, desk: &Desk, mail: &MailServer) -> Went {
        if self.verified {
            return Ok(());
        }
        if let Some(link) = mail.links(&self.email, "verify-email").first() {
            desk.ask(
                &Request::anyone("/auth/verify-email", &json!({ "token": link })),
                204,
            )?;
            self.verified = true;
        }
        Ok(())
    }

    fn see_who_they_are(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let seen = desk.ask(&Request::get("/users/me", &self.token), 200)?;
        let account = json!({ "id": self.id, "email": self.email, "name": in_full(&self.name) });
        match lost(&seen.json(), &account) {
            Some(lost) => Err(desk.wrong(&seen, &lost)),
            None => Ok(()),
        }
    }

    fn refresh(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let session = json!({ "refreshToken": self.refresh_token });
        let session = desk.ask(&Request::anyone("/auth/refresh", &session), 200)?;
        self.token = session.text("accessToken");
        self.refresh_token = session.text("refreshToken");
        Ok(())
    }

    pub fn order(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let total = TOTALS[self.orders.len() % TOTALS.len()];
        let request = Request::post("/orders", &self.token, &json!({ "totalCents": total }));
        self.keep(&desk.ask(&request, 201)?.json());
        Ok(())
    }

    /// Remembers what every release shows of an order: a new one may show
    /// more.
    fn keep(&mut self, order: &Value) {
        let shown = [
            "id",
            "customerId",
            "totalCents",
            "status",
            "placedAt",
            "cancelledAt",
        ];
        let known: Value = shown
            .iter()
            .map(|name| (*name, order[*name].clone()))
            .collect();
        let id = order["id"].as_str().unwrap_or_default().to_owned();
        self.orders.insert(id, known);
    }

    /// The id of an order that they have not cancelled.
    fn placed(&self) -> Option<&String> {
        let mut placed = self
            .orders
            .iter()
            .filter(|(_, order)| order["status"] == "PLACED");
        placed.next().map(|(id, _)| id)
    }

    fn order_again(&mut self, desk: &Desk, _: &MailServer) -> Went {
        if let Some(id) = self.placed() {
            let request = format!("/orders/{id}/reorder");
            let request = Request::post(&request, &self.token, &Value::Null);
            self.keep(&desk.ask(&request, 201)?.json());
        }
        Ok(())
    }

    fn cancel(&mut self, desk: &Desk, _: &MailServer) -> Went {
        if let Some(id) = self.placed() {
            let request = format!("/orders/{id}/cancel");
            let request = Request::post(&request, &self.token, &Value::Null);
            self.keep(&desk.ask(&request, 200)?.json());
        }
        Ok(())
    }

    /// Exactly the orders that they made, each once and as it was, a few at a
    /// time: one release's cursor may go to the other. Each page shows more of
    /// them, or this would never end.
    fn see_their_orders(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let mut seen = BTreeSet::new();
        let mut cursor = String::new();
        loop {
            let request = format!("/orders?limit=5{cursor}");
            let page = desk.ask(&Request::get(&request, &self.token), 200)?;
            let shown = page.json();
            let before = seen.len();
            for order in shown["items"].as_array().into_iter().flatten() {
                let id = order["id"].as_str().unwrap_or_default();
                let known = self.orders.get(id);
                let lost = known.map_or(Some(format!("{order}")), |known| lost(order, known));
                if let Some(lost) = lost {
                    return Err(desk.wrong(&page, &format!("an order is not as it was: {lost}")));
                }
                if !seen.insert(id.to_owned()) {
                    return Err(desk.wrong(&page, &format!("an order is there twice: {order}")));
                }
            }
            let (shows, made) = (seen.len(), self.orders.len());
            match shown["nextCursor"].as_str() {
                Some(next) if shows > before => cursor = format!("&after={next}"),
                None if shows == made => return Ok(()),
                _ => return Err(desk.wrong(&page, &format!("it shows {shows} orders, not {made}"))),
            }
        }
    }

    pub fn upload(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let number = self.files.len();
        let content = format!("file {number} of {}", self.name).into_bytes();
        let request = format!("/files?name=r%C3%A9sum%C3%A9-{number}.txt");
        let kept = desk.ask(&Request::upload(&request, &self.token, &content), 201)?;
        let name = format!("résumé-{number}.txt");
        self.files.insert(kept.text("id"), File { name, content });
        Ok(())
    }

    /// Exactly the files that they uploaded, each with what is in it.
    fn see_their_files(&mut self, desk: &Desk, _: &MailServer) -> Went {
        let listed = desk.ask(&Request::get("/files?limit=100", &self.token), 200)?;
        let shown = listed.json();
        let kept = self
            .files
            .iter()
            .map(|(id, file)| json!({ "id": id, "name": file.name }));
        let known = json!({ "items": kept.collect::<Vec<_>>() });
        if let Some(lost) = lost(&shown, &known) {
            return Err(desk.wrong(&listed, &format!("a file is not as it was: {lost}")));
        }
        let (seen, kept) = (
            shown["items"].as_array().map_or(0, Vec::len),
            self.files.len(),
        );
        if seen != kept {
            return Err(desk.wrong(&listed, &format!("it shows {seen} files, not {kept}")));
        }
        for (id, file) in &self.files {
            let request = format!("/files/{id}/content");
            let read = desk.ask(&Request::get(&request, &self.token), 200)?;
            if read.body != file.content {
                return Err(desk.wrong(&read, "it holds something else than they uploaded"));
            }
        }
        Ok(())
    }

    /// Not before they have three.
    fn delete_a_file(&mut self, desk: &Desk, _: &MailServer) -> Went {
        if self.files.len() < 3 {
            Ok(())
        } else {
            self.delete_file(desk)
        }
    }

    /// Deletes the first of their files.
    pub fn delete_file(&mut self, desk: &Desk) -> Went {
        if let Some((id, _)) = self.files.pop_first() {
            let file = format!("/files/{id}");
            desk.ask(&Request::delete(&file, &self.token), 204)?;
            desk.ask(&Request::get(&format!("{file}/content"), &self.token), 404)?;
        }
        Ok(())
    }

    fn next_password(&mut self) -> String {
        self.changes += 1;
        password(&self.name, self.changes)
    }

    /// Every other new password takes the one that they have, and no link.
    /// Never while a link is under way, which would work no more.
    fn change_password(&mut self, desk: &Desk, _: &MailServer) -> Went {
        if self.resets > self.used || self.changes % 2 == 0 {
            return Ok(());
        }
        let next = self.next_password();
        let change = json!({ "currentPassword": self.password, "newPassword": next });
        let request = Request::post("/auth/change-password", &self.token, &change);
        let session = desk.ask(&request, 200)?;
        self.is_out(desk)?;
        self.password = next;
        self.token = session.text("accessToken");
        self.refresh_token = session.text("refreshToken");
        Ok(())
    }

    /// Asks for a link, or uses the one that has come since.
    pub fn reset_password(&mut self, desk: &Desk, mail: &MailServer) -> Went {
        if self.resets == self.used {
            let request = Request::anyone(
                "/auth/request-password-reset",
                &json!({ "email": self.email }),
            );
            desk.ask(&request, 202)?;
            self.resets += 1;
        } else if let Some(link) = mail.links(&self.email, "reset-password").get(self.used) {
            let next = self.next_password();
            let reset = json!({ "token": link, "password": next });
            desk.ask(&Request::anyone("/auth/reset-password", &reset), 204)?;
            self.is_out(desk)?;
            self.password = next;
            self.used += 1;
            // The link came by email, so it shows whose the address is too.
            self.verified = true;
            self.start_session(desk)?;
        }
        Ok(())
    }

    /// All that they know is still so, and they get in with what they have,
    /// whichever release it is from: either token, and the password.
    pub fn find_everything(&mut self, desk: &Desk, mail: &MailServer) -> Went {
        self.see_who_they_are(desk, mail)?;
        self.refresh(desk, mail)?;
        self.start_session(desk)?;
        self.see_their_orders(desk, mail)?;
        self.see_their_files(desk, mail)
    }

    /// Whether each email came that they asked for, once. What came instead.
    pub fn got_every_email(&self, mail: &MailServer) -> Result<(), String> {
        for (page, asked) in [("verify-email", 1), ("reset-password", self.resets)] {
            let came = mail.links(&self.email, page).len();
            if came != asked {
                return Err(format!(
                    "{} asked for {asked} links to {page}, and got {came}",
                    self.email
                ));
            }
        }
        Ok(())
    }
}

/// What `name` is called in full, in more than ASCII.
fn in_full(name: &str) -> String {
    format!("{name} O'Añón 李")
}

/// What `name` chooses after so many `changes`: nothing that a stricter rule
/// for new passwords is likely to refuse.
fn password(name: &str, changes: usize) -> String {
    format!("{name} purple monkey dishwasher {changes}")
}

/// Those who ask, each in a thread of their own, until they are to rest.
pub struct Crowd {
    goes_on: Arc<AtomicBool>,
    threads: Vec<JoinHandle<Vec<Person>>>,
}

impl Crowd {
    /// `known` are those who were there before, and go on.
    pub fn ask(desk: &Desk, mail: &Arc<MailServer>, known: Vec<Person>) -> Self {
        let goes_on = Arc::new(AtomicBool::new(true));
        let mut hands: Vec<_> = (0..AT_ONCE).map(|_| Vec::new()).collect();
        for (at, person) in known.into_iter().enumerate() {
            hands[at % AT_ONCE].push(person);
        }
        let threads = hands.into_iter().map(|known| {
            let (desk, mail, goes_on) = (desk.clone(), Arc::clone(mail), Arc::clone(&goes_on));
            thread::spawn(move || ask_on(&desk, &mail, known, &goes_on))
        });
        Self {
            threads: threads.collect(),
            goes_on,
        }
    }

    /// Lets each finish what they are at. Everybody whom nothing failed.
    pub fn rest(self) -> Vec<Person> {
        self.goes_on.store(false, Ordering::SeqCst);
        let people = self.threads.into_iter().map(|thread| thread.join());
        people
            .flat_map(|people| people.expect("no thread panicked"))
            .collect()
    }
}

/// One after another comes by, and now and then somebody new does. Of
/// somebody whose request failed, nobody can say what the server has kept, so
/// they do not come again.
fn ask_on(
    desk: &Desk,
    mail: &MailServer,
    mut known: Vec<Person>,
    goes_on: &AtomicBool,
) -> Vec<Person> {
    /// How many have signed up in this process: each has a name of their own.
    static JOINED: AtomicUsize = AtomicUsize::new(0);
    for visit in 0.. {
        if !goes_on.load(Ordering::SeqCst) {
            break;
        }
        if visit % NEW == 0 {
            let name = format!("person-{}", JOINED.fetch_add(1, Ordering::SeqCst));
            known.extend(Person::sign_up(desk, &name).ok());
        }
        if known.is_empty() {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let mut person = known.remove(0);
        let went = Person::VISIT
            .iter()
            .try_for_each(|does| does(&mut person, desk, mail));
        known.extend(went.ok().map(|()| person));
        thread::sleep(BETWEEN_VISITS);
    }
    known
}

/// Runs `check` for each of `people`, some at the same time.
pub fn each(people: &mut [Person], check: impl Fn(&mut Person) -> Went + Sync) {
    let hands = people.len().div_ceil(AT_ONCE).max(1);
    thread::scope(|scope| {
        for hand in people.chunks_mut(hands) {
            scope.spawn(|| {
                for person in hand {
                    let _ = check(person);
                }
            });
        }
    });
}
