# 0138. Put the token of an emailed link after the `#`

- Status: accepted
- Date: 2026-12-25

## Context

Identity emails two kinds of link, both to the project's web app, whose page posts the link's token to the API ([ADR 0008](0008-identity-module.md)). One confirms an address, and works for 48 hours. The other sets a new password, and works for an hour. Each works once, for whoever has it first: with the second, that is the account.

The token was in the query string, `/reset-password?token=…`, which a browser sends to the web app's server as it opens the link, and again in the `Referer` of what the page loads from there. On 2026-12-25, links that `bento serve` had emailed were opened in Chromium, on a page with a style sheet and a script that reports the page's address, as analytics do. The web app logged each token four times: with the page, the style sheet, the script and the report. So whoever could read those logs, or the ones of a CDN or a proxy in front, could use a link that its user had not used yet.

Bento's own logs hold no query string. The threat model left the web app's to each project, and nothing said so where a project sets `APP_WEB_URL`. Aikido's scan of the code pointed at the links.

Alternatives:

- **Leave the token in the query string, and have each project keep it out of its logs and send `Referrer-Policy: no-referrer`,** which is what [OWASP](https://cheatsheetseries.owasp.org/cheatsheets/Forgot_Password_Cheat_Sheet.html) recommends for the `Referer`. That is a setting in each server, CDN, proxy and analytics service on the way, and nothing shows that one was forgotten.
- **Put the token in the path.** It is sent and logged as the query string is.
- **Email a code to type in, not a link.** A code that people can type can be guessed too, so it needs limits of its own, and every web app would need other pages.
- **Let a link work only in the browser that asked for it.** Many people ask on one device and read their email on another.

## Decision

`EmailIdentityMailer` puts the token in the link's fragment, the part after the `#`: `<APP_WEB_URL>/verify-email#token=…` and `<APP_WEB_URL>/reset-password#token=…`. That part is for the browser alone: it is not in the request that opens the page ([RFC 9110, section 7.1](https://www.rfc-editor.org/rfc/rfc9110#section-7.1)), and browsers take it out of `Referer` ([Referrer Policy, section 8.4](https://w3c.github.io/webappsec-referrer-policy/#strip-url)). The page reads it with a script, takes it out of the address, and posts it to the same routes as before.

Where `APP_WEB_URL` has a `#`, `https://app.example.com/#`, as for a web app whose router keeps its route there, the links stay as they were, `https://app.example.com/#/reset-password?token=…`: their token was after the `#` already.

## Consequences

- The web app's server, and what is in front of it, never get a token, and need no setting for that. In the same trial, with the guide's script in the page, none of what the web app logged held one.
- **Breaking,** for each web app: both pages read the token from `location.hash`, as the [guide](../guides/new-project.md#4-configure-sign-in-and-email) shows. Links that an earlier release sent work for up to 48 hours more, with the token in the query string.
- Scripts on the page still get the token. Taking it out of the address hides it from those that read the address later, but not from all: until a browser loads another page, it remembers the address that it opened, as the name of its navigation entry (`performance.getEntriesByType("navigation")`). On 2026-12-25, Datadog's script (`@datadog/browser-rum` 7.22.0) sent that on, token included, from a page that had taken it out first, and from the page that a single-page app's router showed next. So the guide has analytics and monitoring leave what follows a `#` out of each address that they report.
- Browsers also give the part after the `#` to the page that a redirect leads to, on another site too, and to the web app's service worker, as Chromium did on the same day. Both are for the project to choose. The browser's own history keeps the address, as it did before: a token there is worth nothing once it has been used, or its time has passed.
- A link opened in a tab that already shows its page changes only the part after the `#`, and the browser loads nothing. So the page listens for `hashchange`, as the guide's script does, and loads itself again.
- A page that runs no script cannot read the token. A project with such pages writes its own emails, with the token in the query string, and keeps that out of its logs ([guide](../guides/send-email.md#send-an-email-of-your-own)).
- A link never has two `#`. A second one is not valid ([RFC 3986, section 3.5](https://www.rfc-editor.org/rfc/rfc3986#section-3.5)), and some mail apps end the link before it: K-9 Mail and Thunderbird for Android do, by [their code](https://github.com/thunderbird/thunderbird-android/blob/fb74f0127de26d34b8ce0ea5897ed500ec32c389/legacy/core/src/main/java/com/fsck/k9/message/html/HttpUriParser.kt) on 2026-12-25. The token would be lost there.
- What opens links without running their pages' scripts, as some mail filters do, uses no token up, and sends none on.
- An `http` `APP_WEB_URL` no longer puts a token on the network by itself, but whoever is on the way can still change the page, and have it send them the token. So a start still warns of one off this machine, and says that instead.
- NOT RUN: a link that a mail filter, such as Microsoft Defender's Safe Links, or an email provider's click tracking has rewritten. It must keep the part after the `#`.
