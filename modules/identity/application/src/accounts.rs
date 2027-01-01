//! The accounts that sessions, links and passwords are made for. They are
//! another module's, and each one that comes back is compared with the one
//! that was asked for.

use identity_domain::{Account, UserAccounts};
use kernel::AppError;
use uuid::Uuid;

/// The account with `id`, or `None` if nobody has it. Every flow that looks
/// for an account by its id does so here.
pub(crate) async fn find_account(
    accounts: &dyn UserAccounts,
    id: Uuid,
) -> Result<Option<Account>, AppError> {
    accounts
        .find(id)
        .await?
        .map(|account| asked_for(account, id))
        .transpose()
}

/// Whether the user still has the address that `found` has, the account that a
/// flow began with. Not once they have another one, nor once they are deleted.
///
/// A flow in which somebody proves with a password whose account it is looks
/// again once it has stored the session that they get, and ends that session
/// where this says no. Whoever corrects an address saves the new one first, and
/// then ends the sessions that are there (ADR 0186): one that is stored later
/// finds the new address here.
pub(crate) async fn still_has_its_address(
    accounts: &dyn UserAccounts,
    found: &Account,
) -> Result<bool, AppError> {
    let account = find_account(accounts, found.id).await?;
    Ok(account.is_some_and(|account| account.email == found.email))
}

/// `account`, if it is the one with `id`, which was asked for.
///
/// Whoever can change a database can have it find somebody else's row (ADR
/// 0182), and nothing says that the module with the accounts notices. What
/// is made for the account that came back, and handed to whoever asked,
/// would let one person into another's. So another account than the one that
/// was asked for is an unexpected failure: its text, which only the log
/// gets, names both.
pub(crate) fn asked_for(account: Account, id: Uuid) -> Result<Account, AppError> {
    if account.id == id {
        return Ok(account);
    }
    Err(AppError::internal(format!(
        "the account {} came back where {id} was asked for, so nothing was made for either: \
         somebody may have changed what the database finds. {} says how to look",
        account.id,
        kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
    )))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use identity_domain::jobs::SEND_PASSWORD_RESET;
    use kernel::{Actor, ErrorKind, JobHandler as _};

    use super::*;
    use crate::{
        ChangePasswordInput, SendPasswordReset,
        testing::{AnswersWith, Harness, PASSWORD, code_input, refresh_input},
    };

    fn account(id: Uuid, email: &str) -> Account {
        Account {
            id,
            email: email.to_owned(),
            name: "Ada Lovelace".to_owned(),
        }
    }

    /// That it is refused as an unexpected failure, which names both
    /// accounts in the log and neither to the caller.
    fn assert_refused(flow: &str, refusal: &AppError, asked: Uuid, answered: Uuid) {
        assert_eq!(refusal.kind(), ErrorKind::Internal, "{flow}");
        assert_eq!(refusal.to_string(), "internal error", "{flow}");
        let logged = format!("{refusal:?}");
        for id in [asked, answered] {
            assert!(logged.contains(&id.to_string()), "{flow}: {logged}");
        }
    }

    #[test]
    fn only_the_account_that_was_asked_for_is_taken() {
        let ada = account(Uuid::now_v7(), "ada@example.com");
        let another = Uuid::now_v7();

        assert_eq!(asked_for(ada.clone(), ada.id).unwrap(), ada);
        let refusal = asked_for(ada.clone(), another).unwrap_err();
        assert_refused("asked_for", &refusal, another, ada.id);
    }

    /// Each flow that finds an account by its id: what it makes is that
    /// account's, or is sent to it.
    #[tokio::test]
    async fn no_flow_goes_on_with_another_account_than_the_one_that_it_asked_for() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let bob = harness.sign_up("bob@example.com").await;
        let of_an_app = harness.connected("bob@example.com").await;
        let code = harness.connect("bob@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "bob@example.com")
            .await
            .unwrap();
        let sent = harness.mailer.count("verify-email");
        let ada = account(ada.user_id, "ada@example.com");
        let answers = Arc::new(AnswersWith(ada.clone()));
        let use_cases = harness.on(answers.clone());
        let (flows, apps) = (
            use_cases.accounts().unwrap(),
            use_cases.app_sign_in().unwrap(),
        );
        let as_bob = Actor::user(bob.user_id);
        let another_password = ChangePasswordInput {
            current_password: PASSWORD.to_owned(),
            new_password: Uuid::now_v7().to_string(),
        };
        let resets = SendPasswordReset::new(&harness.ports_on(answers));
        let [job] = &harness.queued(SEND_PASSWORD_RESET)[..] else {
            panic!("one job for the one request");
        };

        let token = &bob.refresh_token;
        let refused = [
            (
                "refresh",
                flows.refresh_session.execute(token).await.map(drop),
            ),
            (
                "sign out elsewhere",
                flows.sign_out_other_sessions.execute(token).await,
            ),
            (
                "change the password",
                flows
                    .change_password
                    .execute(&as_bob, harness.in_session(&bob), another_password)
                    .await
                    .map(drop),
            ),
            (
                "verify the address",
                flows.resend_email_verification.execute(&as_bob).await,
            ),
            ("reset the password", resets.handle(job).await),
            (
                "exchange an app's code",
                apps.exchange_app_code
                    .execute(&code_input(&code))
                    .await
                    .map(drop),
            ),
            (
                "refresh an app's token",
                apps.refresh_app_session
                    .execute(&refresh_input(&of_an_app.refresh_token))
                    .await
                    .map(drop),
            ),
        ];

        for (flow, result) in refused {
            let refusal = result.expect_err(flow);
            assert_refused(flow, &refusal, bob.user_id, ada.id);
        }
        assert_eq!(harness.mailer.count("verify-email"), sent);
        assert_eq!(harness.mailer.count("reset-password"), 0);
        // Nothing of Bob's was spent or ended: it goes on as it was once the
        // accounts answer as they should.
        harness.sign_in("bob@example.com", PASSWORD).await.unwrap();
        harness
            .accounts
            .refresh_session
            .execute(token)
            .await
            .unwrap();
        let exchange = &harness.app_sign_in().exchange_app_code;
        exchange.execute(&code_input(&code)).await.unwrap();
    }
}
