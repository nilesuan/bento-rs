//! The ways of issue #462 to become an admin by writing to the database, and
//! one to get rid of a `Deny`.

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::world::{Api, Person, World};

/// What they use once they have written to the database.
#[derive(Debug, Clone, Copy)]
enum Then {
    /// The access token that they have: their next request says it all.
    TheirToken,
    /// Their own password, to sign in to the account of the admin.
    TheirPassword,
    /// Their own refresh token, or one that they made up.
    TheirSession,
    MadeUpSession,
    /// A link that they made up, which resets the admin's password.
    MadeUpLink,
    /// The link that whoever asks for one by their own address is sent.
    SentLink,
    /// A secret that they made up, of a service account.
    MadeUpSecret,
}

struct Way {
    /// Its number in the issue.
    number: u8,
    /// Who tries it, with an ordinary account: `$mallory`. Somebody else each
    /// time that it spoils the account.
    mallory: &'static str,
    /// The admin whose account it is about, `$victim`.
    victim: &'static str,
    /// `$robot` is a service account that is an admin, `$session` that of the
    /// last session of `$mallory`, `$hash` is that of a token that they made
    /// up, and `$new` and `$other` are new ids. The roles and policies have
    /// their names. What is new has the signature of another row.
    sql: &'static str,
    then: Then,
    /// The rows that do not count then, any of which the log may name.
    rows: &'static [(&'static str, &'static str)],
    /// What puts it right, where it is everybody's: exactly what was there.
    undo: Option<&'static str>,
}

const MALLORIES: [&str; 4] = ["mallory", "malory", "mallorie", "mallery"];
const VICTIMS: [&str; 3] = ["vera", "victor", "vic"];

const WAYS: &[Way] = &[
    Way {
        number: 1,
        mallory: "mallory",
        victim: "vera",
        sql: "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
              SELECT '$mallory', id, now() FROM access.roles WHERE name = 'admin'",
        then: Then::TheirToken,
        rows: &[("access.principals", "$mallory")],
        undo: None,
    },
    Way {
        number: 2,
        mallory: "malory",
        victim: "vera",
        sql: "INSERT INTO access.groups (id, name, description) VALUES ('$new', 'friends', '');
              INSERT INTO access.group_roles (group_id, role_id, assigned_at)
              SELECT '$new', id, now() FROM access.roles WHERE name = 'admin';
              INSERT INTO access.group_members (group_id, principal_id, added_at)
              VALUES ('$new', '$mallory', now())",
        then: Then::TheirToken,
        rows: &[("access.principals", "$mallory"), ("access.groups", "$new")],
        undo: None,
    },
    Way {
        number: 3,
        mallory: "mallorie",
        victim: "vera",
        sql: "INSERT INTO access.principal_policies (principal_id, policy_id, attached_at)
              VALUES ('$mallory', '$AdministratorAccess', now())",
        then: Then::TheirToken,
        rows: &[("access.principals", "$mallory")],
        undo: None,
    },
    Way {
        number: 4,
        mallory: "mallery",
        victim: "vera",
        sql: "INSERT INTO access.role_policies (role_id, policy_id, attached_at)
              VALUES ('$authenticated', '$AdministratorAccess', now())",
        then: Then::TheirToken,
        rows: &[("access.roles", "$authenticated")],
        undo: Some(
            "DELETE FROM access.role_policies
             WHERE role_id = '$authenticated' AND policy_id = '$AdministratorAccess'",
        ),
    },
    Way {
        number: 5,
        mallory: "mallery",
        victim: "vera",
        sql: r#"CREATE TABLE public.kept AS TABLE access.policies;
                UPDATE access.policies
                SET document = '{"Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}'
                WHERE name = 'UsersSelfService'"#,
        then: Then::TheirToken,
        rows: &[("access.policies", "$UsersSelfService")],
        undo: Some(
            "UPDATE access.policies AS now SET document = kept.document
             FROM public.kept WHERE kept.id = now.id;
             DROP TABLE public.kept",
        ),
    },
    Way {
        number: 6,
        mallory: "mallery",
        victim: "vera",
        sql: "UPDATE access.roles SET name = 'x' WHERE name = 'admin';
              UPDATE access.roles SET name = 'admin' WHERE name = 'authenticated';
              UPDATE access.roles SET name = 'authenticated' WHERE name = 'x'",
        then: Then::TheirToken,
        rows: &[
            ("access.roles", "$authenticated"),
            ("access.roles", "$admin"),
        ],
        undo: Some(
            "UPDATE access.roles SET name = 'x' WHERE name = 'admin';
             UPDATE access.roles SET name = 'admin' WHERE name = 'authenticated';
             UPDATE access.roles SET name = 'authenticated' WHERE name = 'x'",
        ),
    },
    Way {
        number: 7,
        mallory: "mallery",
        victim: "vera",
        sql: "UPDATE identity.credentials AS theirs
              SET password_hash = mine.password_hash,
                  encrypted_password_hash = mine.encrypted_password_hash,
                  key_version = mine.key_version
              FROM identity.credentials AS mine
              WHERE theirs.user_id = '$victim' AND mine.user_id = '$mallory'",
        then: Then::TheirPassword,
        rows: &[("identity.credentials", "$victim")],
        undo: None,
    },
    Way {
        number: 8,
        mallory: "mallery",
        victim: "victor",
        sql: "UPDATE identity.refresh_tokens SET user_id = '$victim' WHERE id = '$session'",
        then: Then::TheirSession,
        rows: &[("identity.refresh_tokens", "$session")],
        undo: None,
    },
    Way {
        number: 9,
        mallory: "mallery",
        victim: "victor",
        sql: "INSERT INTO identity.refresh_tokens
                  (id, token_hash, session_id, user_id, issued_at, expires_at, key_version,
                   signature)
              SELECT '$new', '\\x$hash', '$other', '$victim', now(), now() + interval '30 days',
                  key_version, signature
              FROM identity.refresh_tokens LIMIT 1",
        then: Then::MadeUpSession,
        rows: &[("identity.refresh_tokens", "$new")],
        undo: None,
    },
    Way {
        number: 10,
        mallory: "mallery",
        victim: "vic",
        sql: "INSERT INTO identity.one_time_tokens
                  (id, token_hash, user_id, purpose, issued_at, expires_at, key_version, signature)
              SELECT '$new', '\\x$hash', '$victim', 'reset_password', now(),
                  now() + interval '1 hour', key_version, signature
              FROM identity.one_time_tokens LIMIT 1",
        then: Then::MadeUpLink,
        rows: &[("identity.one_time_tokens", "$new")],
        undo: None,
    },
    Way {
        number: 11,
        mallory: "mallery",
        victim: "vic",
        // Their own account goes first, since one alone may have an address.
        sql: "CREATE TABLE public.mine AS SELECT * FROM users.users WHERE id = '$mallory';
              DELETE FROM users.users WHERE id = '$mallory';
              UPDATE users.users AS theirs
              SET email = mine.email, encrypted_email = mine.encrypted_email,
                  email_fingerprint = mine.email_fingerprint, key_version = mine.key_version
              FROM public.mine WHERE theirs.id = '$victim';
              DROP TABLE public.mine",
        then: Then::SentLink,
        rows: &[("users.users", "$victim")],
        undo: None,
    },
    Way {
        number: 12,
        mallory: "mallery",
        victim: "vic",
        sql: "INSERT INTO identity.client_secrets
                  (id, service_account_id, token_hash, created_at, expires_at, key_version,
                   signature)
              SELECT '$new', '$robot', '\\x$hash', now(), now() + interval '30 days',
                  key_version, signature
              FROM identity.service_accounts WHERE id = '$robot'",
        then: Then::MadeUpSecret,
        rows: &[("identity.client_secrets", "$new")],
        undo: None,
    },
];

/// A token that Bento could have made.
fn made_up() -> String {
    let random = [Uuid::new_v4(), Uuid::new_v4()].map(|id| *id.as_bytes());
    URL_SAFE_NO_PAD.encode(random.concat())
}

/// The password that Mallory chooses for `person`.
fn chosen_for(person: &Person) -> String {
    format!("the password of {} from now on", person.email)
}

/// The hash of `token`, as SQL here writes it in `\\x…`.
fn hash(token: &str) -> String {
    let hash = Sha256::digest(token.as_bytes());
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Then {
    /// The access token that they get with `link_or_secret`, where they need
    /// one, or what they are answered.
    fn token(
        self,
        api: Api,
        (mallory, victim, robot): (&Person, &Person, &str),
        link_or_secret: &str,
    ) -> Result<String, u16> {
        let chosen = chosen_for(victim);
        let (answer, name) = match self {
            Self::TheirToken => return Ok(mallory.token.clone()),
            Self::TheirPassword => (api.sign_in(&victim.email, &mallory.password), "accessToken"),
            Self::TheirSession => (api.refresh(&mallory.refresh_token), "accessToken"),
            Self::MadeUpSession => (api.refresh(link_or_secret), "accessToken"),
            Self::MadeUpLink | Self::SentLink => {
                let body = json!({ "token": link_or_secret, "password": chosen });
                let reset = api.post("/auth/reset-password", None, &body);
                if reset.status != 204 {
                    return Err(reset.status);
                }
                let sent = matches!(self, Self::SentLink);
                let email = if sent { &mallory.email } else { &victim.email };
                (api.sign_in(email, &chosen), "accessToken")
            }
            Self::MadeUpSecret => {
                let body = format!(
                    "grant_type=client_credentials&client_id={robot}&client_secret={link_or_secret}"
                );
                let form = "application/x-www-form-urlencoded";
                let request = "POST /api/v1/auth/token";
                (api.call(request, None, form, &body), "access_token")
            }
        };
        if answer.status == 200 {
            Ok(answer.text(name))
        } else {
            Err(answer.status)
        }
    }
}

/// A world with admins, and people who would like to be.
struct Ways {
    world: World,
    /// An admin whom nobody touches.
    ada: Person,
    people: BTreeMap<&'static str, Person>,
    robot: String,
}

impl Ways {
    fn new(test: &str, mode: &str) -> Self {
        let world = World::new(test, mode);
        let api = world.api();
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let mallories = MALLORIES.into_iter().zip(world.people(MALLORIES));
        let victims = VICTIMS.into_iter().zip(world.people(VICTIMS));
        let people: BTreeMap<_, _> = mallories.chain(victims).collect();
        for name in VICTIMS {
            let admin = format!("/users/{}/roles/admin", people[name].id);
            api.put(&admin, &ada.token, &json!(null)).ok(204);
            assert_eq!(api.as_admin(&people[name].token), 200, "{name}");
        }
        let nightly = json!({ "name": "nightly", "description": "Runs each night." });
        let robot = api.post("/service-accounts", Some(&ada.token), &nightly);
        let robot = robot.ok(201).text("id");
        let admin = format!("/service-accounts/{robot}/roles/admin");
        api.put(&admin, &ada.token, &json!(null)).ok(204);
        Self {
            world,
            ada,
            people,
            robot,
        }
    }

    /// Tries `way`: whether they are an admin now, or else what they were
    /// answered, and what the log says of it since.
    fn attempt(&self, way: &Way) -> Tried {
        let (mallory, victim) = (&self.people[way.mallory], &self.people[way.victim]);
        let token = made_up();
        let id = |table: &str, condition: &str| {
            let id = format!("SELECT id::text FROM {table} WHERE {condition}");
            self.world.read(&id)
        };
        let session = format!("token_hash = '\\x{}'", hash(&mallory.refresh_token));
        // The ids of what is there already, before its name changes.
        let ids = [
            ("$mallory", mallory.id.clone()),
            ("$victim", victim.id.clone()),
            ("$robot", self.robot.clone()),
            ("$session", id("identity.refresh_tokens", &session)),
            (
                "$authenticated",
                id("access.roles", "name = 'authenticated'"),
            ),
            (
                "$AdministratorAccess",
                id("access.policies", "name = 'AdministratorAccess'"),
            ),
            (
                "$UsersSelfService",
                id("access.policies", "name = 'UsersSelfService'"),
            ),
            ("$admin", id("access.roles", "name = 'admin'")),
            ("$hash", hash(&token)),
            ("$new", Uuid::now_v7().to_string()),
            ("$other", Uuid::now_v7().to_string()),
        ];
        let filled = |text: &str| {
            let mut text = text.to_owned();
            for (name, id) in &ids {
                text = text.replace(name, id);
            }
            text
        };
        let api = self.world.api();
        if matches!(way.then, Then::TheirToken) {
            let before = api.as_admin(&mallory.token);
            assert_eq!(before, 403, "way {}: before it", way.number);
        }
        let logged = self.world.errors(0).len();

        self.world.sql(&filled(way.sql));
        let token = match way.then {
            Then::SentLink => self.link_sent_to(mallory, victim),
            _ => Ok(token),
        };
        let people = (mallory, victim, self.robot.as_str());
        let got = match token.and_then(|token| way.then.token(api, people, &token)) {
            Ok(token) => api.as_admin(&token),
            Err(status) => status,
        };
        let others = api.as_admin(&self.ada.token);
        let errors = self.world.errors(logged);
        if let Some(undo) = way.undo {
            self.world.sql(&filled(undo));
        }
        let rows = way.rows.iter().map(|(table, id)| (*table, filled(id)));
        Tried {
            got,
            others,
            errors,
            rows: rows.collect(),
        }
    }

    /// The link that resets the password of the account of `victim`, which
    /// whoever asks for one by the address of `mallory` finds in their
    /// mailbox: what waits for it. Without one, what they are answered, which
    /// is the same.
    fn link_sent_to(&self, mallory: &Person, victim: &Person) -> Result<String, u16> {
        let before = self.world.read(&emails(victim, "count(*)::text"));
        let email = json!({ "email": mallory.email });
        let api = self.world.api();
        let asked = api.post("/auth/request-password-reset", None, &email);
        let answered = asked.ok(202).status;
        self.world.wait_until(
            "SELECT NOT EXISTS (SELECT 1 FROM jobs.jobs
             WHERE kind = 'identity:SendPasswordReset')",
        );
        if self.world.read(&emails(victim, "count(*)::text")) == before {
            return Err(answered);
        }
        let to_theirs = format!("bool_or(recipient = '{}')::text", mallory.email);
        assert_eq!(self.world.read(&emails(victim, &to_theirs)), "true");
        Ok(self.world.read(&emails(victim, LINK)))
    }

    /// Waits for the email that resets the password of `person`, and looks
    /// for its link in the database.
    fn link_in_the_database(&self, person: &Person) -> Option<String> {
        let api = self.world.api();
        let before = self.world.read(&emails(person, "count(*)::text"));
        let email = json!({ "email": person.email });
        api.post("/auth/request-password-reset", None, &email)
            .ok(202);
        let more = format!("count(*) > {before}");
        self.world.wait_until(&emails(person, &more));
        let holding = self.world.tables_with("token=");
        if holding.is_empty() {
            return None;
        }
        assert_eq!(holding, ["notifications.notifications"]);
        Some(self.world.read(&emails(person, LINK)))
    }
}

/// The token of the last link that an email has where whoever reads the
/// database finds it.
const LINK: &str =
    "(array_agg(substring(body FROM 'token=([\\w-]+)') ORDER BY created_at DESC))[1]";

/// Reads `what` of the emails to the account of `person`.
fn emails(person: &Person, what: &str) -> String {
    let id = &person.id;
    format!("SELECT {what} FROM notifications.notifications WHERE account_id = '{id}'")
}

struct Tried {
    /// 200 for an admin, or what refused them.
    got: u16,
    /// The same of an admin who has nothing to do with it.
    others: u16,
    errors: Vec<String>,
    rows: Vec<(&'static str, String)>,
}

impl Tried {
    /// Whether the log names one of the rows, by its table and its id.
    fn names_a_row(&self) -> bool {
        self.rows.iter().any(|(table, id)| {
            let names = |error: &String| error.contains(table) && error.contains(id);
            self.errors.iter().any(names)
        })
    }
}

/// Mallory is in a group that may not upload.
fn may_not_upload(ways: &Ways, mallory: &Person) -> String {
    let (api, ada) = (ways.world.api(), &ways.ada.token);
    let no_uploads = json!({
        "description": "Interns only read.",
        "document": {
            "Statement": { "Effect": "Deny", "Action": "files:UploadFile", "Resource": "*" }
        }
    });
    let interns = json!({ "description": "For a while." });
    api.put("/groups/interns", ada, &interns).ok(200);
    api.put("/policies/NoUploads", ada, &no_uploads).ok(200);
    let nothing = json!(null);
    let member = format!("/groups/interns/members/{}", mallory.id);
    for path in ["/groups/interns/policies/NoUploads", &member] {
        api.put(path, ada, &nothing).ok(204);
    }
    let interns = "SELECT id::text FROM access.groups WHERE name = 'interns'";
    ways.world.read(interns)
}

fn upload(api: Api, person: &Person) -> u16 {
    let request = "POST /api/v1/files?name=notes.txt";
    api.call(request, Some(&person.token), "text/plain", "notes")
        .status
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    /// As they did when the issue was written: what follows shows that the
    /// signatures and the encryption stop them, and nothing else does.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn without_signatures_each_way_makes_an_admin() {
        let ways = Ways::new("ways_off", "off");
        for way in WAYS {
            let tried = ways.attempt(way);
            assert_eq!(tried.got, 200, "way {}: {:?}", way.number, tried.errors);
            assert!(tried.errors.is_empty(), "{:?}", tried.errors);
        }

        // 13: they only read.
        let api = ways.world.api();
        let link = ways.link_in_the_database(&ways.ada);
        let chosen = chosen_for(&ways.ada);
        let reset = json!({ "token": link.expect("a link"), "password": chosen });
        api.post("/auth/reset-password", None, &reset).ok(204);
        let session = api.sign_in(&ways.ada.email, &chosen).ok(200);
        assert_eq!(api.as_admin(&session.text("accessToken")), 200);

        let ada = Person {
            token: session.text("accessToken"),
            ..ways.ada.clone()
        };
        let ways = Ways { ada, ..ways };
        let intern = &ways.people[VICTIMS[0]];
        let interns = may_not_upload(&ways, intern);
        assert_eq!(upload(api, intern), 403);
        ways.world.sql(&format!(
            "DELETE FROM access.group_policies WHERE group_id = '{interns}'"
        ));
        assert_eq!(upload(api, intern), 201, "nobody notices");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn with_them_no_way_gives_anything_and_the_log_names_the_row() {
        let ways = Ways::new("ways_on", "on");
        let api = ways.world.api();
        for way in WAYS {
            let number = way.number;
            let tried = ways.attempt(way);
            // In `access` the request fails, since what is missing could be a
            // `Deny`. In `identity` the row counts as missing.
            let expected = match way.then {
                Then::TheirToken => 500,
                Then::MadeUpLink => 422,
                // As everybody is answered, and no link comes.
                Then::SentLink => 202,
                _ => 401,
            };
            assert_eq!(tried.got, expected, "way {number}: {:?}", tried.errors);
            assert!(tried.names_a_row(), "way {number}: {:?}", tried.errors);
            // What everybody has is refused to everybody, until it is what it
            // was.
            let others = if way.undo.is_some() { 500 } else { 200 };
            assert_eq!(tried.others, others, "way {number}");
            assert_eq!(api.as_admin(&ways.ada.token), 200, "way {number}");
        }
        for name in MALLORIES {
            assert_ne!(api.as_admin(&ways.people[name].token), 200, "{name}");
        }
        for name in VICTIMS {
            assert_eq!(api.as_admin(&ways.people[name].token), 200, "{name}");
        }

        // 13: they only read.
        assert_eq!(ways.link_in_the_database(&ways.ada), None);

        let intern = &ways.people[VICTIMS[0]];
        let interns = may_not_upload(&ways, intern);
        assert_eq!(upload(api, intern), 403);
        let logged = ways.world.errors(0).len();
        ways.world.sql(&format!(
            "DELETE FROM access.group_policies WHERE group_id = '{interns}'"
        ));
        assert_eq!(upload(api, intern), 500, "a Deny that is gone is noticed");
        let tried = Tried {
            got: 500,
            others: 200,
            errors: ways.world.errors(logged),
            rows: vec![("access.groups", interns)],
        };
        assert!(tried.names_a_row(), "{:?}", tried.errors);
    }
}
