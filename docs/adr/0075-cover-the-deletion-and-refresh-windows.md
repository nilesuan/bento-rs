<!-- coderabbit-ai-generated:v1 -->

# 0075. Cover the deletion and refresh windows in a deleted user's revocation

- Status: accepted
- Date: 2026-12-16
- Amends [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md) and the identity revocation lifetime in [0042](0042-erase-a-user-in-every-module.md)

The deletion writes the revocation before the account disappears. The deletion can take up to one request timeout after that write, and a refresh that still saw the account can take up to another request timeout to issue its token. With a timeout longer than a minute, the original entry could expire while that token was still valid.

Keep the entry for an hour and a minute plus twice `APP_REQUEST_TIMEOUT_SECS`: one window for deletion, one for refresh, the maximum access token lifetime, and the existing minute of margin. Every erasure pass uses the same rule. Both stores keep the later of the existing and requested principal expiry, so a write from an instance with a shorter timeout cannot cut an entry short. Redis compares and writes atomically; the cache server must allow `EVAL`, `PTTL` and `SET` for principal revocations. The timeout itself and the lifetime of tokens do not change.
