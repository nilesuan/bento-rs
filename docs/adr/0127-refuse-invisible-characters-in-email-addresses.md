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
- **Read an address stored before as one with U+FFFD everywhere**, not only where people see it. No module could then show it as it is. But its user could no longer sign in with a password, their emails would go to an address that is not theirs, and what other modules hold under the address would stay when the user is deleted.

## Decision

- **`Email::parse` refuses an address that holds an invisible character**, with `users.invalid_email`, as it refuses one that holds a space. Every new address goes through it: sign-up's, over REST and GraphQL, and that of an identity provider's user on their first call.
- **Unicode says which characters those are**: its format characters (general category `Cf`), the others that it tells programs to draw as nothing (`Default_Ignorable_Code_Point`), and those that it leaves to private use (`Co`), which each font draws as it likes: OpenSymbol, which comes with LibreOffice, holds a blank for three of them. Six more, which it counts as letters, marks or symbols, are drawn as a blank, such as U+2800, the braille pattern with no dots, or as nothing, such as U+16FE4, the filler of the Khitan small script. The list is `INVISIBLE`, in `modules/users/domain/src/email.rs`, and a test compares it with Unicode's tables. A few format characters do show, such as the signs that go with Arabic numbers. They are refused too, which keeps the rule short: no name is spelled with them.
- **A dot above, U+0307, is accepted only on the letters from `a` to `z` that Unicode has a character with it for**, such as the `z` of `ż`, which some programs write as two characters. On anything else it may not show: Unicode has an `i` and a `j`, Cyrillic ones too, lose their own dot to a mark above them, so many fonts draw them the same with this one as without, and a dotless `ı` with it as an `i`.
- **An address stored before is kept as it is, and people see U+FFFD, the replacement character, in place of each such character.** `Email::from_stored` takes what earlier releases took. The Postgres adapter reads with it, so a list of users that holds such an address still loads, and an account is looked up with it, so whoever signed up with such an address still signs in with it. `Email`'s `as_str` gives the address exactly, to look up, to send to and to erase by, and its `Display` gives it as people should see it, which the API shows. `parse` refuses U+FFFD too, so that nobody signs up with what such an address is shown as. Two that differ only in which of these characters they hold are shown the same: their users' ids tell them apart.

## Consequences

- Nobody loses their account, but someone may have made one to pass for another person, and an admin may have given it a role meant for them. The [changelog](../../CHANGELOG.md#security) has a query that finds the accounts with such an address, and says what to check.
- For those accounts, the address that the API shows is not the one that they have. So a client signs a user in, or asks for a reset link, with what they typed, never with what the API showed.
- `UserSummary`, which the users module gives to others, holds the address exactly, since emails are sent to it. A module that shows it to people shows the user's id too. The payload of the job that erases a deleted user's data holds the address exactly as well, for the modules that find their data by it. If that job dies, an admin reads the payload as it is, and goes by the id in it.
- **Addresses can still look alike**: by a letter that looks like another, such as a Cyrillic one for a Latin `a`; by an accent written as a mark of its own, `e` and U+0301 for `é`; or by a small mark that a font draws over a stroke of the letter, as some do a Hebrew point on an `f`. Real addresses hold such letters and marks. So an address still does not say who someone is. What [ADR 0100](0100-give-a-role-by-the-users-id-never-by-an-address.md) decided stands: `bento grant-role` takes a user's id, and prints by its number each character of the address that is not plain ASCII, an invisible one that was stored before among them.
- **A font can leave out a character that it should draw**, and no list can follow every font's mistakes. Of 1,061 fonts tried, WenQuanYi Zen Hei, a common one for Chinese on Linux, leaves a gap for 124 characters: rare Chinese ones, some Japanese ones, such as U+309D, and four that no version of Unicode has assigned. Carlito, which stands in for Calibri there, draws nothing for eight marks, such as U+034B. All but those four belong to scripts and notations in use, so they are accepted. So is every character that Unicode has not assigned and does not say to draw as nothing: where no font knows one, programs draw a box or a mark for it.
- Some real addresses are refused: those whose name, before the `@`, is written with a joiner, as some words of Persian and of India's languages are, or holds an emoji made with one or with U+FE0F; and those with a dot above a letter that Unicode has no such character for, such as `q` and U+0307. A domain that holds a joiner has an ASCII form too, `xn--…`, which is accepted. An address typed with a Turkish `İ` is refused as well: in lower case it is an `i` with U+0307, another address than the same one typed with an `i`.
- Should a new version of Unicode add such a character, the test fails once the `regex-syntax` crate has its tables, and whoever updates the crate adds the character to the list. Versions 16, 17 and 18 name the same ones.
- Users' names may still hold these characters. Some are written with joiners, and two users may have the same name anyway.
