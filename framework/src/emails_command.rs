//! What the `emails` command does: it shows what became of the emails to an
//! address, of one email, or of those that failed. An operator cannot see it
//! with SQL, since whom an email is to is encrypted in the outbox, as is what
//! the mail server answered (ADR 0184).

use std::time::Duration;

use kernel::{AppError, SecondsFormat, Timestamp};
use notifications_application::NotificationsUseCases;
use notifications_domain::{
    EmailAddress, EmailRecord, NotificationId, NotificationStatus, Shown, WhichEmails,
};
use uuid::Uuid;

use crate::{
    commands::spelled_out, standard_input::read_line, terminal::on_one_line, time_limit::within,
};

/// Which emails to show.
///
/// An address is never an argument: it is read from standard input
/// ([`read`](Self::read)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailsCommand {
    /// The latest to the address that standard input holds.
    ListTo,
    /// The one with this id, as the payload of a dead job names it.
    Show(Uuid),
    /// The latest whose last try failed, whoever they are to.
    ListFailing,
}

impl EmailsCommand {
    /// How to call it, where the program was started as `program`.
    pub fn usage(program: &str) -> String {
        format!(
            "usage: {program} emails list, or {program} emails list <id>, or {program} emails \
             list --failing. The first shows the latest emails to the address that it reads from \
             standard input: in the arguments, it would stay in the shell's history"
        )
    }

    /// Reads what follows `emails` on the command line. `None` for anything
    /// but one of [`usage`](Self::usage)'s calls, whole.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let args: Vec<String> = args.into_iter().collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["list"] => Some(Self::ListTo),
            ["list", "--failing"] => Some(Self::ListFailing),
            ["list", id] => Some(Self::Show(Uuid::parse_str(id).ok()?)),
            _ => None,
        }
    }

    /// The address that standard input holds for it: one line. Empty where
    /// it takes none.
    pub fn read(&self) -> anyhow::Result<String> {
        match self {
            Self::ListTo => read_line("address"),
            Self::Show(_) | Self::ListFailing => Ok(String::new()),
        }
    }

    /// Looks for them, for `typed`, what [`read`](Self::read) gave, and
    /// returns what to print. It takes no longer than `limit`, as a request
    /// takes no longer than `APP_REQUEST_TIMEOUT_SECS`.
    ///
    /// Each email has some lines, a name and a value with a tab between, and
    /// an empty one after them. Its text is never among them.
    pub async fn run(
        &self,
        typed: String,
        notifications: &NotificationsUseCases,
        limit: Duration,
    ) -> Result<String, AppError> {
        let which = match *self {
            Self::ListTo => WhichEmails::To(EmailAddress::parse(&typed)?),
            Self::Show(id) => WhichEmails::WithId(NotificationId::from_uuid(id)),
            Self::ListFailing => WhichEmails::Failing,
        };
        let found = within(limit, notifications.list_emails.execute(&which)).await?;
        if found.is_empty() {
            return Ok(match self {
                Self::ListTo => "no email to this address is in the outbox\n",
                Self::Show(_) => "no email with this id is in the outbox\n",
                Self::ListFailing => "no email in the outbox has failed a try\n",
            }
            .to_owned());
        }
        Ok(found.iter().map(lines).collect())
    }
}

fn lines(email: &EmailRecord) -> String {
    let at = |time: Timestamp| time.to_rfc3339_opts(SecondsFormat::Secs, true);
    let status = match email.status {
        NotificationStatus::Pending => "pending",
        NotificationStatus::Sent => "sent",
        NotificationStatus::Failed => "failed",
    };
    let mut lines = format!(
        "email\t{}\nstatus\t{status}\nattempts\t{}\nqueued\t{}\n",
        email.id,
        email.attempts,
        at(email.created_at)
    );
    if email.status == NotificationStatus::Pending {
        lines.push_str(&format!("next try\t{}\n", at(email.next_attempt_at)));
    }
    if let Some(sent) = email.sent_at {
        lines.push_str(&format!("sent\t{}\n", at(sent)));
    }
    if let Some(account) = email.account_id {
        lines.push_str(&format!("account\t{account}\n"));
    }
    lines.push_str(&format!("to\t{}\n", shown(&email.to, spelled_out)));
    lines.push_str(&format!(
        "subject\t{}\n",
        shown(&email.subject, on_one_line)
    ));
    if let Some(error) = &email.last_error {
        lines.push_str(&format!("last error\t{}\n", shown(error, on_one_line)));
    }
    lines.push('\n');
    lines
}

/// `value`, as `write` has it, or why it cannot be read, in brackets.
fn shown(value: &Shown, write: fn(&str) -> String) -> String {
    match value {
        Ok(value) => write(value),
        Err(why) => format!("({})", on_one_line(why)),
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Clock, SystemClock};
    use notifications_application::QueueEmailInput;

    use super::*;
    use crate::{
        InMemory, Modules,
        testing::{Books, program},
    };

    const ID: &str = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    fn read(line: &str) -> Option<EmailsCommand> {
        EmailsCommand::from_args(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn each_call_is_read_and_one_that_is_not_whole_or_says_more_is_refused() {
        let id = Uuid::parse_str(ID).unwrap();
        assert_eq!(read("list"), Some(EmailsCommand::ListTo));
        assert_eq!(read(&format!("list {ID}")), Some(EmailsCommand::Show(id)));
        assert_eq!(read("list --failing"), Some(EmailsCommand::ListFailing));

        for line in [
            "",
            "show",
            // In the arguments, it would be in the history by now, but the
            // usage says where it belongs.
            "list ada@example.com",
            &format!("list {ID} {ID}"),
            &format!("list {ID} --failing"),
            "list --failed",
        ] {
            assert_eq!(read(line), None, "{line:?}");
        }
    }

    async fn queue(modules: &Modules, to: &str, subject: &str) {
        let input = QueueEmailInput {
            account_id: Some(Uuid::parse_str(ID).unwrap()),
            to: to.to_owned(),
            subject: subject.to_owned(),
            body: "https://app.example/verify#token=secret".to_owned(),
        };
        let queued = modules.notifications.queue_email.execute(input).await;
        queued.expect("queued");
    }

    /// What `emails <call>` prints on `modules`, with `typed` on standard
    /// input.
    async fn run(modules: &Modules, call: EmailsCommand, typed: &str) -> Result<String, AppError> {
        let limit = Duration::from_secs(30);
        call.run(typed.to_owned(), &modules.notifications, limit)
            .await
    }

    #[tokio::test]
    async fn the_emails_to_an_address_are_shown_the_newest_first_without_their_text() {
        let program = program().module(Books).build();
        let modules = program.in_memory(InMemory::default()).await;
        let modules = modules.expect("the modules start");
        queue(&modules, "élodie@example.com", "Confirm your address").await;
        queue(&modules, "bob@example.com", "Not hers").await;
        queue(&modules, "Élodie@example.com", "Reset your password").await;

        let said = run(&modules, EmailsCommand::ListTo, "Élodie@Example.com").await;

        let said = said.expect("they are there");
        let now = SystemClock.now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let (today, _) = now.split_once('T').expect("a date and a time");
        let emails: Vec<_> = said.split_terminator("\n\n").collect();
        assert_eq!(emails.len(), 2, "{said}");
        for (email, address, subject) in [
            (emails[0], "\\u{c9}lodie@example.com", "Reset your password"),
            (
                emails[1],
                "\\u{e9}lodie@example.com",
                "Confirm your address",
            ),
        ] {
            let lines: Vec<_> = email
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .collect();
            let names: Vec<_> = lines.iter().map(|(name, _)| *name).collect();
            assert_eq!(
                names,
                [
                    "email", "status", "attempts", "queued", "next try", "account", "to", "subject"
                ]
            );
            assert!(lines[3].1.starts_with(today), "{email}");
            assert_eq!(
                [lines[1].1, lines[2].1, lines[5].1, lines[6].1, lines[7].1],
                ["pending", "0", ID, address, subject]
            );
            let id = EmailsCommand::Show(Uuid::parse_str(lines[0].1).expect("an id"));
            assert_eq!(
                run(&modules, id, "").await.expect("it"),
                format!("{email}\n\n")
            );
        }
        assert!(!said.contains("secret"), "{said}");

        for (call, typed, answer) in [
            (
                EmailsCommand::ListTo,
                "carol@example.com",
                "no email to this address",
            ),
            (
                EmailsCommand::Show(Uuid::now_v7()),
                "",
                "no email with this id",
            ),
            (
                EmailsCommand::ListFailing,
                "",
                "no email in the outbox has failed",
            ),
        ] {
            let said = run(&modules, call, typed).await.expect("an answer");
            assert!(said.starts_with(answer), "{said}");
        }
        let refused = run(&modules, EmailsCommand::ListTo, "élodie").await;
        let refused = refused.expect_err("no address");
        assert_eq!(refused.code(), "notifications.invalid_recipient");
        assert!(!format!("{refused:?}").contains("lodie"), "{refused:?}");
    }

    #[test]
    fn what_somebody_else_wrote_stays_on_its_line() {
        let now = SystemClock.now();
        let email = EmailRecord {
            id: NotificationId::generate(),
            account_id: None,
            status: NotificationStatus::Failed,
            attempts: 1,
            to: Err("needs version 3".to_owned()),
            // Whoever signs up may choose a part of one.
            subject: Ok("Hi \u{202e}adA\u{2028}to\t999\u{2029}, \u{200b}you".to_owned()),
            last_error: Some(Ok("550 no\r\n\u{1b}[2J\u{9b}2Jsuch mailbox".to_owned())),
            created_at: now,
            next_attempt_at: now,
            sent_at: None,
        };
        let said = lines(&email);
        let end = "to\t(needs version 3)\n\
                   subject\tHi \\u{202e}adA\\u{2028}to\\t999\\u{2029}, \\u{200b}you\n\
                   last error\t550 no\\r\\n\\u{1b}[2J\\u{9b}2Jsuch mailbox\n\n";
        assert!(said.ends_with(end), "{said}");
        assert!(!said.contains("next try"), "nothing tries it again: {said}");
    }
}
