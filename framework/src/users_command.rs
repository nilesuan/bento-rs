//! What the `users` command does: it finds a person's account, and puts a
//! mistyped address or name right, called as the system. An operator cannot
//! do either with SQL, since both are encrypted in the table (ADR 0184). Once
//! somebody has another address, the sessions that they had end, and so do the
//! links in the emails that they got (ADR 0186): those of this server, not of
//! an identity provider.

use std::time::Duration;

use kernel::{Actor, AppError, SecondsFormat};
use users_application::CorrectUserInput;
use users_domain::{Corrected, UserError};
use uuid::Uuid;

use crate::{
    Modules,
    commands::spelled_out,
    standard_input::read_line,
    time_limit::{within, within_or_say},
};

/// What the correction of an address that was stopped may leave: it saves the
/// address first.
const MAY_BE_CORRECTED: &str = "the address may be corrected, but the sessions and the links in \
                                emails from before may still work. Correct it once more, to the \
                                same address";

/// What to do about a person's account.
///
/// An address or a name is never an argument, which every user of the machine
/// can list, and which the shell keeps in its history: it is read from
/// standard input ([`read`](Self::read)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsersCommand {
    /// Whose address standard input holds.
    Find,
    /// The address and the name of the user with this id.
    Show(Uuid),
    /// Gives the user with this id the address that standard input holds, and
    /// ends their sessions, and the links in the emails that they got.
    CorrectEmail(Uuid, Sure),
    /// Gives the user with this id the name that standard input holds.
    CorrectName(Uuid, Sure),
}

/// Whether the operator has made sure that the id is a person's, where
/// something in the database says that it is a service account's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sure {
    No,
    IsAPerson,
}

impl UsersCommand {
    /// How to call it, where the program was started as `program`.
    pub fn usage(program: &str) -> String {
        format!(
            "usage: {program} users find, or {program} users find <id>, or {program} users \
             correct <id> --email, or {program} users correct <id> --name. The address to find, \
             and the new address or name, are read from standard input: in the arguments, they \
             would stay in the shell's history. A correction takes --is-a-person as well, which \
             {} explains",
            kernel::document!(
                "docs/product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name"
            )
        )
    }

    /// Reads what follows `users` on the command line. `None` for anything
    /// but one of [`usage`](Self::usage)'s calls, whole.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let args: Vec<String> = args.into_iter().collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let id = |id: &str| Uuid::parse_str(id).ok();
        match args.as_slice() {
            ["find"] => Some(Self::Find),
            ["find", user] => Some(Self::Show(id(user)?)),
            ["correct", user, field] => Self::correction(field, id(user)?, Sure::No),
            ["correct", user, field, "--is-a-person"] => {
                Self::correction(field, id(user)?, Sure::IsAPerson)
            }
            _ => None,
        }
    }

    fn correction(field: &str, id: Uuid, sure: Sure) -> Option<Self> {
        match field {
            "--email" => Some(Self::CorrectEmail(id, sure)),
            "--name" => Some(Self::CorrectName(id, sure)),
            _ => None,
        }
    }

    /// What standard input holds for it: one line, which it asks for on
    /// standard error if somebody is to type it. Empty where it takes none.
    pub fn read(&self) -> anyhow::Result<String> {
        let wanted = match self {
            Self::Find => "address",
            Self::Show(_) => return Ok(String::new()),
            Self::CorrectEmail(..) => "new address",
            Self::CorrectName(..) => "new name",
        };
        read_line(wanted)
    }

    /// Does it with `typed`, what [`read`](Self::read) gave, as the system,
    /// and returns what to print. It takes no longer than `limit`, as a
    /// request takes no longer than `APP_REQUEST_TIMEOUT_SECS`.
    ///
    /// Who is found by an address is a line, with a tab between their id and
    /// when their account was made. Who is shown by their id has a line for
    /// the address, with each character that is not plain ASCII by its
    /// number, since it may pass for another's, and one for the name.
    pub async fn run(
        &self,
        typed: String,
        modules: &Modules,
        limit: Duration,
    ) -> Result<String, AppError> {
        let answer = self.answer(typed, modules);
        match self {
            Self::CorrectEmail(..) => within_or_say(limit, MAY_BE_CORRECTED, answer).await,
            _ => within(limit, answer).await,
        }
    }

    async fn answer(&self, typed: String, modules: &Modules) -> Result<String, AppError> {
        let (system, users) = (Actor::system(), &modules.users);
        match *self {
            Self::Find => {
                let directory = &modules.user_directory;
                let found = directory.find_user_by_email(&typed).await?;
                let id = found.ok_or(UserError::NotFound)?.id;
                let user = users.get_user.execute(&system, id).await?;
                let made = user.created_at.to_rfc3339_opts(SecondsFormat::Secs, true);
                Ok(format!("{id}\t{made}\n"))
            }
            Self::Show(id) => {
                let user = users.get_user.execute(&system, id).await?;
                let address = spelled_out(user.email.as_str());
                Ok(format!("email\t{address}\nname\t{}\n", user.name))
            }
            Self::CorrectEmail(id, sure) => {
                let input = CorrectUserInput::Email(typed);
                let is_a_person = sure == Sure::IsAPerson;
                let correct = &users.correct_user;
                let corrected = correct.execute(&system, id, &input, is_a_person).await?;
                let by_a_provider = modules.identity.accounts().is_err();
                Ok(has_the_address(id, corrected, by_a_provider))
            }
            Self::CorrectName(id, sure) => {
                let input = CorrectUserInput::Name(typed);
                let is_a_person = sure == Sure::IsAPerson;
                let correct = &users.correct_user;
                correct.execute(&system, id, &input, is_a_person).await?;
                Ok(format!("{id} has the new name.\n"))
            }
        }
    }
}

/// What to print of the user with this id once they have another address,
/// where an identity provider keeps the accounts, or this server does.
fn has_the_address(id: Uuid, corrected: Corrected, by_a_provider: bool) -> String {
    let give_it_one = format!("give it a name too, with `users correct {id} --name`.");
    match (corrected, by_a_provider) {
        (Corrected::Whole, false) => format!(
            "{id} has the new address. The sessions that they had have ended, and so have the \
             links in the emails that they got. Without a cache server (CACHE_URL), an access \
             token that they already have works until it expires. Their password and their roles \
             stay: if somebody else may have set that password, have them ask for a new one at \
             the new address.\n"
        ),
        (Corrected::NameUnreadable, false) => format!(
            "{id} has the new address. The sessions that it had have ended, and so have the \
             links in the emails that it got. Nobody can read its name either, so nobody signs in \
             with it yet: {give_it_one}\n"
        ),
        (Corrected::Whole, true) => format!(
            "{id} has the new address here. Their sessions go on, since they are the identity \
             provider's, as their password is. Correct the address there too, and end the \
             sessions there.\n"
        ),
        (Corrected::NameUnreadable, true) => format!(
            "{id} has the new address here. Nobody can read its name either: {give_it_one} Its \
             sessions go on, since they are the identity provider's. Correct the address there \
             too, and end the sessions there.\n"
        ),
    }
}

#[cfg(test)]
mod tests {
    use identity_application::{SignInInput, SignUpInput};
    use kernel::{Author, ChangeFilter, PageRequest};
    use users_application::RegisterUserInput;

    use super::*;
    use crate::{
        InMemory, Modules,
        testing::{Books, program},
    };

    const ID: &str = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    fn read(line: &str) -> Option<UsersCommand> {
        UsersCommand::from_args(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn each_call_is_read_and_one_that_is_not_whole_or_says_more_is_refused() {
        let id = Uuid::parse_str(ID).unwrap();
        assert_eq!(read("find"), Some(UsersCommand::Find));
        assert_eq!(read(&format!("find {ID}")), Some(UsersCommand::Show(id)));
        assert_eq!(
            read(&format!("correct {ID} --email")),
            Some(UsersCommand::CorrectEmail(id, Sure::No))
        );
        assert_eq!(
            read(&format!("correct {ID} --name")),
            Some(UsersCommand::CorrectName(id, Sure::No))
        );
        assert_eq!(
            read(&format!("correct {ID} --email --is-a-person")),
            Some(UsersCommand::CorrectEmail(id, Sure::IsAPerson))
        );
        assert_eq!(
            read(&format!("correct {ID} --name --is-a-person")),
            Some(UsersCommand::CorrectName(id, Sure::IsAPerson))
        );

        for line in [
            "",
            "list",
            // In the arguments, it would be in the history by now, but the
            // usage says where it belongs.
            "find ada@example.com",
            &format!("find {ID} {ID}"),
            "correct",
            "correct ada@example.com --email",
            &format!("correct {ID}"),
            &format!("correct {ID} --email ada@example.com"),
            &format!("correct {ID} --email --name"),
            &format!("correct {ID} --is-a-person"),
            &format!("correct {ID} --is-a-person --email"),
        ] {
            assert_eq!(read(line), None, "{line:?}");
        }
    }

    async fn modules() -> Modules {
        let program = program().module(Books).build();
        let modules = program.in_memory(InMemory::default()).await;
        modules.expect("the modules start")
    }

    async fn sign_up(modules: &Modules, email: &str, name: &str) -> Uuid {
        let input = RegisterUserInput {
            id: None,
            email: email.to_owned(),
            name: name.to_owned(),
        };
        let user = modules.users.register_user.execute(input).await;
        user.expect("an account").id
    }

    /// What `users <call>` prints on `modules`, with `typed` on standard input.
    async fn run(modules: &Modules, call: UsersCommand, typed: &str) -> Result<String, AppError> {
        let limit = Duration::from_secs(30);
        call.run(typed.to_owned(), modules, limit).await
    }

    #[test]
    fn behind_an_identity_provider_it_says_that_the_sessions_go_on() {
        let id = Uuid::now_v7();
        for corrected in [Corrected::Whole, Corrected::NameUnreadable] {
            for (by_a_provider, says) in [(true, "sessions go on"), (false, "have ended")] {
                let said = has_the_address(id, corrected, by_a_provider);
                assert!(said.starts_with(&format!("{id} has the new address")));
                assert!(said.contains(says), "{said}");
                assert_eq!(said.contains("have ended"), !by_a_provider, "{said}");
                let unreadable = corrected == Corrected::NameUnreadable;
                assert_eq!(said.contains("--name"), unreadable, "{said}");
                // The provider's token opens the account, whatever its name.
                let shut_out = unreadable && !by_a_provider;
                assert_eq!(said.contains("nobody signs in"), shut_out, "{said}");
            }
        }
    }

    #[tokio::test]
    async fn an_address_finds_an_id_and_an_id_shows_whose_it_is() {
        let modules = modules().await;
        let ada = sign_up(&modules, "ada@example.com", "Ada Lovelace").await;
        let elodie = sign_up(&modules, "élodie@example.com", "Élodie").await;

        let found = run(&modules, UsersCommand::Find, "Ada@Example.com")
            .await
            .expect("she is found");
        let (id, made) = found.trim_end().split_once('\t').expect("two fields");
        assert_eq!(id, ada.to_string());
        assert!(made.parse::<kernel::Timestamp>().is_ok(), "{made}");

        let shown = run(&modules, UsersCommand::Show(ada), "").await;
        assert_eq!(
            shown.expect("she is there"),
            "email\tada@example.com\nname\tAda Lovelace\n"
        );
        let shown = run(&modules, UsersCommand::Show(elodie), "").await;
        assert_eq!(
            shown.expect("she is there"),
            "email\t\\u{e9}lodie@example.com\nname\tÉlodie\n"
        );

        for (call, typed) in [
            (UsersCommand::Find, "bob@example.com"),
            (UsersCommand::Find, "ada"),
            (UsersCommand::Show(Uuid::now_v7()), ""),
        ] {
            let nobody = run(&modules, call, typed).await.unwrap_err();
            assert_eq!(nobody.code(), "users.not_found", "{call:?}");
        }
    }

    /// Way 11 of #462, by the operator's hand: Mallory can write to the
    /// database, adds a user with the id of a program that may do much, and
    /// says that their address there is mistyped.
    #[tokio::test]
    async fn a_user_with_the_id_of_a_service_account_is_not_corrected() {
        let modules = modules().await;
        let accounts = modules.identity.service_accounts();
        let create = &accounts.expect("built in").create_service_account;
        let program = create.execute(&Actor::system(), "worker", "").await;
        let program = program.expect("a service account").id;
        let input = RegisterUserInput {
            id: Some(program),
            email: "mistyped@example.com".to_owned(),
            name: "Mallory".to_owned(),
        };
        let added = modules.users.register_user.execute(input).await;
        added.expect("a user under its id");

        for (call, typed) in [
            (
                UsersCommand::CorrectEmail(program, Sure::No),
                "mallory@example.com",
            ),
            (
                UsersCommand::CorrectEmail(program, Sure::IsAPerson),
                "mallory@example.com",
            ),
            (UsersCommand::CorrectName(program, Sure::No), "Mallory M"),
        ] {
            let refused = run(&modules, call, typed).await.unwrap_err();
            assert_eq!(refused.code(), "users.id_of_service_account");
        }
        let shown = run(&modules, UsersCommand::Show(program), "").await;
        assert_eq!(
            shown.expect("the user stays as it was"),
            "email\tmistyped@example.com\nname\tMallory\n"
        );
    }

    /// Whoever reads the address that somebody had may be signed in as them.
    #[tokio::test]
    async fn another_address_ends_the_sessions_that_they_had_and_another_name_ends_none() {
        let modules = modules().await;
        let accounts = modules.identity.accounts().expect("built in");
        let password = Uuid::now_v7().to_string();
        let input = SignUpInput {
            email: "ada@exmaple.com".to_owned(),
            name: "Ada".to_owned(),
            password: password.clone(),
        };
        let session = accounts.sign_up.execute(&Actor::system(), input).await;
        let session = session.expect("an account");
        let ada = session.user_id;
        let (authenticate, refresh) = (&modules.identity.authenticate, &accounts.refresh_session);

        let call = UsersCommand::CorrectName(ada, Sure::No);
        run(&modules, call, "Ada Lovelace")
            .await
            .expect("corrected");
        let session = refresh.execute(&session.refresh_token).await;
        let session = session.expect("another name ends nothing");
        let works = authenticate.execute(&session.access_token).await;
        assert!(works.is_ok());

        let call = UsersCommand::CorrectEmail(ada, Sure::No);
        let said = run(&modules, call, "ada@example.com").await;
        let said = said.expect("corrected");
        assert!(said.contains("have ended"), "{said}");
        let refused = authenticate.execute(&session.access_token).await;
        assert_eq!(refused.unwrap_err().code(), "identity.invalid_token");
        let refused = refresh.execute(&session.refresh_token).await;
        let refused = refused.expect_err("the session has ended").code();
        assert_eq!(refused, "identity.invalid_refresh_token");

        for (email, signs_in) in [("ada@exmaple.com", false), ("ada@example.com", true)] {
            let input = SignInInput {
                email: email.to_owned(),
                password: password.clone(),
            };
            let session = accounts.sign_in.execute(&Actor::system(), input).await;
            assert_eq!(session.is_ok(), signs_in, "{email}");
        }
    }

    #[tokio::test]
    async fn a_correction_is_kept_and_recorded_as_the_systems_and_shows_no_value() {
        let modules = modules().await;
        let ada = sign_up(&modules, "ada@exmaple.com", "Aad").await;
        sign_up(&modules, "bob@example.com", "Bob").await;

        for (call, typed) in [
            (UsersCommand::CorrectEmail(ada, Sure::No), "Ada@Example.com"),
            (UsersCommand::CorrectName(ada, Sure::No), "Ada Lovelace"),
        ] {
            let said = run(&modules, call, typed).await.expect("corrected");
            assert!(said.starts_with(&ada.to_string()), "{said}");
            for value in ["example.com", "exmaple.com", "Lovelace", "Aad"] {
                assert!(!said.contains(value), "{said}");
            }
        }
        let shown = run(&modules, UsersCommand::Show(ada), "").await;
        assert_eq!(
            shown.expect("she is there"),
            "email\tada@example.com\nname\tAda Lovelace\n"
        );

        for (call, typed, code) in [
            (
                UsersCommand::CorrectEmail(ada, Sure::No),
                "bob@example.com",
                "users.email_taken",
            ),
            (
                UsersCommand::CorrectEmail(ada, Sure::No),
                "ada",
                "users.invalid_email",
            ),
            (
                UsersCommand::CorrectName(ada, Sure::No),
                "\u{1b}[31m",
                "users.invalid_name",
            ),
        ] {
            let refused = run(&modules, call, typed).await.unwrap_err();
            assert_eq!(refused.code(), code);
            assert!(!format!("{refused:?}").contains(typed), "{refused:?}");
        }

        let page = PageRequest::first(10).expect("a page");
        let list = &modules.audit.list_changes;
        let changes = list
            .execute(&Actor::system(), &ChangeFilter::default(), page)
            .await
            .expect("the one list of changes");
        let made: Vec<_> = changes
            .items()
            .iter()
            .filter(|change| change.principal == Some(ada))
            .map(|change| (change.by, change.action.as_str()))
            .collect();
        assert_eq!(made, [(Author::System, "users:CorrectUser"); 2]);
    }
}
