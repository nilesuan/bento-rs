# 0127. Refuse invisible characters in email addresses

- Status: accepted
- Date: 2026-12-23
- Amends [0100](0100-give-a-role-by-the-users-id-never-by-an-address.md)

## Context

The users module's `Email` refused whitespace and control characters, but no other character that does not show. So anyone could sign up with `ada\u{200b}@example.com`, where `\u{200b}` is a zero-width space: an account beside Ada's, whose address a browser shows as `ada@example.com`. It takes no mailbox, since an account works before its address is confirmed. An admin who looks for Ada in the list of users finds both, and may give a role to the wrong one, or delete the right one.

An address may hold letters outside ASCII ([RFC 6531](https://www.rfc-editor.org/rfc/rfc6531)), and whoever has one must be able to sign up with it.

Alternatives:

- **Take the characters out, and accept the rest.** It would help someone who pasted one by mistake. But then everything that compares addresses must take out the same ones: the limits on attempts count an address as it was typed, trimmed and lower-cased ([ADR 0038](0038-limit-attempts.md)), so each such character added to it would start a new count for the same account.
- **Accept ASCII only.** Fewer addresses could look like another, and real ones would be refused.
- **Refuse an address that looks like one already taken**, as [UTS #39](https://www.unicode.org/reports/tr39/) compares identifiers. It covers letters that look alike too. It needs tables of them, a column to compare, and a rule for the addresses that clash today.
- **Accept the two joiners where a language needs them**, as domain names do ([RFC 5892](https://www.rfc-editor.org/rfc/rfc5892)). It needs tables of how letters join.
- **Accept them all, and mark them wherever an address is shown.** Every client, email and query of every project would have to.

## Decision

- **`Email::parse` refuses an address that holds an invisible character**, with `users.invalid_email`, as it refuses one that holds a space. Every address that comes in goes through it: sign-up's, over REST and GraphQL, and that of an identity provider's user on their first call.
- **Unicode says which characters those are**: its format characters (general category `Cf`), and the others that it tells programs to draw as nothing (`Default_Ignorable_Code_Point`). Six more, which it counts as letters, marks or symbols, are drawn as a blank, such as U+2800, the braille pattern with no dots, or as nothing, such as U+16FE4, the filler of the Khitan small script. The list is `INVISIBLE`, in `modules/users/domain/src/email.rs`, and a test compares it with Unicode's tables. A few format characters do show, such as the signs that go with Arabic numbers. They are refused too, which keeps the rule short: no name is spelled with them.
- **A dot above, U+0307, is accepted only on the letters from `a` to `z` that Unicode has a character with it for**, such as the `z` of `ż`, which some programs write as two characters. On anything else it may not show: Unicode has an `i` and a `j`, Cyrillic ones too, lose their own dot to a mark above them, so many fonts draw them the same with this one as without, and a dotless `ı` with it as an `i`.
- **A stored address is read with U+FFFD, the replacement character, in place of each**, by `Email::from_stored`, since earlier releases accepted them ([conventions](../conventions.md#domain-modelling)). So a list of users that holds such an address still loads, and shows that it is not the one it looks like. `parse` refuses U+FFFD too, so that nobody signs up with what such an address is shown as. Two that differ only in which of these characters they hold read the same: their users' ids tell them apart.

## Consequences

- An account whose address was stored with one keeps its sessions, and an identity provider's user is still found by their identity. But no address that anyone types finds it, so nobody signs in to it with a password any more, or is sent a reset link for it. Any other email to its user, such as a new link to confirm the address, goes to the address as it is read, which is nobody's. So an operator looks for such accounts before the upgrade, while their users can still sign in. The [changelog](../../CHANGELOG.md#security) has a query that finds them, and what to check before one is deleted or its address corrected: someone may have made it to pass for someone else, and an admin may have given it a role meant for them.
- When an admin deletes such an account, the emails about it are erased, since each names the account. One that a project's own code queued to the address alone, before this change, is no longer found, and is deleted with the others, `MAIL_RETENTION_DAYS` after its last try.
- **Addresses can still look alike**: by a letter that looks like another, such as a Cyrillic one for a Latin `a`; by an accent written as a mark of its own, `e` and U+0301 for `é`; or by a small mark that a font draws over a stroke of the letter, as some do a Hebrew point on an `f`. Real addresses hold such letters and marks. So an address still does not say who someone is. What [ADR 0100](0100-give-a-role-by-the-users-id-never-by-an-address.md) decided stands: `bento grant-role` takes a user's id, and prints by its number each character of the address that is not plain ASCII, so an invisible one that was stored as `\u{fffd}`.
- Some real addresses are refused: those whose name, before the `@`, is written with a joiner, as some words of Persian and of India's languages are, or holds an emoji made with one or with U+FE0F; and those with a dot above a letter that Unicode has no such character for, such as `q` and U+0307. A domain that holds a joiner has an ASCII form too, `xn--…`, which is accepted. An address typed with a Turkish `İ` is refused as well: in lower case it is an `i` with U+0307, which until now made it another address than the same one typed with an `i`.
- Should a new version of Unicode add such a character, the test fails once the `regex-syntax` crate has its tables, and whoever updates the crate adds the character to the list. Versions 16, 17 and 18 name the same ones.
- Users' names may still hold these characters. Some are written with joiners, and two users may have the same name anyway.
