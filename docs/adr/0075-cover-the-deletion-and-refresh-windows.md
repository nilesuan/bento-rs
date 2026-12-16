<!-- coderabbit-ai-generated:v1 -->

# 0075. Cover the deletion and refresh windows in a deleted user's revocation

- Status: accepted
- Date: 2026-12-16
- Amends [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md) and the identity revocation lifetime in [0042](0042-erase-a-user-in-every-module.md)

The deletion writes the revocation before the account disappears. The deletion can take up to one request timeout after that write, and a refresh that still saw the account can take up to another request timeout to issue its token. With a timeout longer than a minute, the original entry could expire while that token was still valid.

Keep the entry for an hour and a minute plus twice `APP_REQUEST_TIMEOUT_SECS`: one window for deletion, one for refresh, the maximum access token lifetime, and the existing minute of margin. Every erasure pass uses the same lifetime so rewriting the entry does not cut it short when instances use the same timeout. The timeout itself and the lifetime of tokens do not change.
