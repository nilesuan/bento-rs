use identity_domain::{
    Account, OneTimeToken, OneTimeTokenRepository, SecretToken, TokenPurpose, UserAccounts,
};
use kernel::{AppError, Clock};
use uuid::Uuid;

use crate::accounts::find_account;

/// Stores a new one-time token for an email link and returns its secret,
/// which only the email will carry.
pub(crate) async fn issue_link_token(
    tokens: &dyn OneTimeTokenRepository,
    clock: &dyn Clock,
    user_id: Uuid,
    purpose: TokenPurpose,
) -> Result<SecretToken, AppError> {
    let secret = SecretToken::generate();
    tokens
        .insert(&OneTimeToken::issue(
            secret.hash(),
            user_id,
            purpose,
            clock.now(),
        ))
        .await?;
    Ok(secret)
}

/// As [`issue_link_token`], for a user who may have gone since: returns the
/// account that the email goes to as well, and `None` where no user has the
/// id.
///
/// The email goes to the address that the user has once the token is stored,
/// not to the one they had before. Whoever gives them another address saves
/// that first, and ends the links that it then finds
/// ([`OneTimeTokenRepository::delete_all_and_end_sessions`], ADR 0186). So a
/// token stored too late to be found goes to the new address, and never to
/// whoever reads the old one.
pub(crate) async fn issue_link(
    accounts: &dyn UserAccounts,
    tokens: &dyn OneTimeTokenRepository,
    clock: &dyn Clock,
    user_id: Uuid,
    purpose: TokenPurpose,
) -> Result<Option<(Account, SecretToken)>, AppError> {
    // First, so that nothing is stored for an id that nobody has.
    if find_account(accounts, user_id).await?.is_none() {
        return Ok(None);
    }
    let secret = issue_link_token(tokens, clock, user_id, purpose).await?;
    let account = find_account(accounts, user_id).await?;
    Ok(account.map(|account| (account, secret)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use identity_domain::jobs::SEND_PASSWORD_RESET;
    use kernel::{Actor, JobHandler as _};
    use uuid::Uuid;

    use crate::{
        ResetPasswordInput, SendPasswordReset, SignUpInput,
        testing::{FoundThenCorrected, Harness},
    };

    const MISTYPED: &str = "ada@exmaple.com";
    const RIGHT: &str = "ada@example.com";

    /// The links that were there have ended by the time that the flow stores
    /// its own, which so goes on, and would be in the hands of whoever reads
    /// the mistyped address.
    #[tokio::test]
    async fn a_link_that_is_made_while_an_address_is_corrected_goes_to_the_new_one() {
        let harness = Harness::new();
        harness.sign_up(MISTYPED).await;
        let request = &harness.accounts.request_password_reset;
        request
            .execute(&Actor::anonymous(), MISTYPED)
            .await
            .unwrap();
        let [job] = &harness.queued(SEND_PASSWORD_RESET)[..] else {
            panic!("one job for the one request");
        };

        let accounts = Arc::new(FoundThenCorrected::new(&harness, RIGHT));
        let resets = SendPasswordReset::new(&harness.ports_on(accounts));
        resets.handle(job).await.unwrap();

        assert_eq!(harness.mailer.last_link("reset-password", MISTYPED), None);
        let link = harness.mailer.last_link("reset-password", RIGHT);
        let reset = ResetPasswordInput {
            token: link.expect("a link at the new address"),
            password: Uuid::now_v7().to_string(),
        };
        harness
            .accounts
            .reset_password
            .execute(reset)
            .await
            .unwrap();

        // And a link to confirm the address. Bob mistyped his, too.
        let bob = harness.sign_up("bob@exmaple.com").await.user_id;
        let first = harness.mailer.last_link("verify-email", "bob@exmaple.com");
        let accounts = Arc::new(FoundThenCorrected::new(&harness, "bob@example.com"));
        let flows = harness.on(accounts);
        let resend = &flows.accounts().unwrap().resend_email_verification;
        resend.execute(&Actor::user(bob)).await.unwrap();

        let last = harness.mailer.last_link("verify-email", "bob@exmaple.com");
        assert_eq!(last, first, "the one of the sign-up, and none since");
        let link = harness.mailer.last_link("verify-email", "bob@example.com");
        let verify = &harness.accounts.verify_email;
        let refused = verify.execute(&first.expect("a link")).await.unwrap_err();
        assert_eq!(refused.code(), "identity.invalid_link");
        verify.execute(&link.expect("a link")).await.unwrap();

        // And the first such link, of a sign-up that is still under way.
        let accounts = Arc::new(FoundThenCorrected::new(&harness, "eve@example.com"));
        let flows = harness.on(accounts);
        let sign_up = &flows.accounts().unwrap().sign_up;
        let input = SignUpInput {
            email: "eve@exmaple.com".to_owned(),
            name: "Eve".to_owned(),
            password: Uuid::now_v7().to_string(),
        };
        sign_up.execute(&Actor::anonymous(), input).await.unwrap();

        let to_the_old = harness.mailer.last_link("verify-email", "eve@exmaple.com");
        assert_eq!(to_the_old, None);
        let link = harness.mailer.last_link("verify-email", "eve@example.com");
        verify.execute(&link.expect("a link")).await.unwrap();
    }
}
