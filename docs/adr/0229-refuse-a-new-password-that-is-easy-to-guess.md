# 0229. Refuse a new password that is easy to guess

- Status: accepted
- Date: 2026-12-31
- Amends [0008](0008-identity-module.md)

## Context

Until now, any 12 to 128 characters were a password. On 2026-12-30, for #532, sign-up took `password1234`, `123456789123`, `qwerty123456`, `aaaaaaaaaaaa`, `bento-bento-bento` and the person's own address. The limits on attempts ([ADR 0038](0038-limit-attempts.md)) leave ten guesses an account in each quarter of an hour, and such passwords are among the first ten.

NIST SP 800-63B-4 asks for 15 characters where a password is all that protects an account, as here, and for a list of passwords that are common, expected or known to have leaked, the name of the service and of the person among them. It forbids rules on which characters a password holds, since people answer them with `Password2026!`. OWASP ASVS 5.0 asks for the 3,000 most used passwords that the other rules would let through.

[zxcvbn](https://docs.rs/zxcvbn) estimates how many guesses reach a password, from words, names, dates, rows of keys and repeats. On its own it does not do, as trials on 2026-12-31 showed:

- **It lets in what people make up to please a rule.** Its total adds 10,000 times as many guesses for each part after the second. So `Password2026!!!` gets 3 of 4 points, for being three parts, and so did 2,982 of 3,000 like it: a common word, a year or a row of digits, and marks.
- **It does not know most long passwords that many people use:** it refuses 515 of the 3,000 most used ones of 15 characters or more. `30secondstomars` and `102030405060708090` pass.
- **It can take over half a second.** It looks up every part of a password once for each way to read it, and `4`, `@`, `1`, `!` and sixteen more characters may each stand for a letter. 100 characters full of them took it 520 to 670 ms, and `correct horse battery staple` 0.3 ms. Anybody could have sent such a password to sign-up.

Alternatives:

- **A list alone.** It has no end: `Password2027!!!` is not on it.
- **A service that knows the passwords that have leaked.** It knows far more than a list, and every sign-up would depend on it. That can come later, behind a port.
- **To keep 12 characters.** People then add three to what they had, which the other rules see through.

## Decision

**A new password has 15 to 128 characters, and is refused if it is easy to guess.** Signing up, resetting a password and changing it ask, over REST and GraphQL, and so does `bento seed`. Four things make it easy, none of which minds capitals ([guessable.rs](../../modules/identity/domain/src/guessable.rs)):

- **It is on a list of 3,000,** the most used passwords of 15 characters or more, as it is or without its marks.
- **It is made of what anybody could know:** the person's address and name, what the program is called (`Service::name`), and the address of the web app (`APP_WEB_URL`). These count for nothing, also backwards or with a `0` for an `o`, so the rest has to be hard to guess by itself.
- **zxcvbn reaches it in fewer than 100 million guesses,** where it gives 3 points. The guesses for each part and the order of the parts count, and what zxcvbn adds for their number does not.
- **Its letters and digits are easy to guess by themselves,** with ten times as many guesses for each mark.

**The work has a limit, and the limit a proof.** At most the first 40 characters are judged, and fewer where many of them can stand for letters. [judged_part.rs](../../modules/identity/domain/src/judged_part.rs) says how many, in a contract ([ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)). The slowest password that a search for slow ones found takes 6 ms.

**The answer says why:** still 422 `identity.weak_password`, with the length, or which of the reasons above it is, and a hint at what to do. It never repeats the password.

**Nobody pays for a refusal.** The length is checked first. At sign-up and at a change, the attempt is counted before the rest is, so that nobody has passwords judged without end. A reset looks at the link first, without spending it, so the person tries another password with the same link.

**Signing in asks nothing.** Whoever has a password that would be refused now signs in with it as before. Its hash is made again when the settings of the hashes change, as for any other password. Until now, one that the rules had come to refuse kept its old hash.

**No flag and no setting:** it holds for everybody at once.

## Consequences

- An account that has a weak password keeps it, until a reset or a change. Nobody is told.
- A password that is easy to guess for another reason gets in: one that the person uses elsewhere and that has leaked, or a saying in a language of which zxcvbn has no words. It knows English ones, and names.
- A few good passwords are refused, and the person takes another one. Of 21,000 made at random, from three to five words or from 15 or 16 characters, it was one.
- The domain crate takes in zxcvbn, which does no I/O, but reads the clock for which year it is, since a recent year is an easy guess. It makes the program 1.2 MB larger, most of it lists of words and names.
- A new release of zxcvbn may judge otherwise, and may take longer for something else. The tests hold passwords that must pass, that must not, and that took long.
- The list says which passwords were used most in the leaks up to 2015. It holds fingerprints, the first 64 bits of SHA-256, since many of the passwords are obscene, or somebody's name. This made it, from [SecLists](https://github.com/danielmiessler/SecLists) (MIT licence):

  ```sh
  list=https://raw.githubusercontent.com/danielmiessler/SecLists/f79c915b715cd42f08358999605e04fa0874dfe3
  curl -fsS "$list/Passwords/Common-Credentials/xato-net-10-million-passwords-1000000.txt" |
    tr A-Z a-z | LC_ALL=C awk 'length >= 15 && !seen[$0]++ && ++n <= 3000' |
    while IFS= read -r used; do printf %s "$used" | sha256sum | cut -c 1-16; done |
    LC_ALL=C sort > modules/identity/domain/src/common_passwords.txt
  ```
