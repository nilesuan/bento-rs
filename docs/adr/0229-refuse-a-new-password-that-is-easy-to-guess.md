# 0229. Refuse a new password that is easy to guess

- Status: accepted
- Date: 2026-12-31
- Amends [0008](0008-identity-module.md)
- Amends [0038](0038-limit-attempts.md): each new password that is tried with a reset link counts, at the link's user: `reset_link`
- Amends [0137](0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md): that is one more flow, so at most eight events every 5 seconds in each process

## Context

Until now, any 12 to 128 characters were a password. On 2026-12-30, for #532, sign-up took `password1234`, `123456789123`, `qwerty123456`, `aaaaaaaaaaaa`, `bento-bento-bento` and the person's own address. The limits on attempts ([ADR 0038](0038-limit-attempts.md)) leave ten guesses an account in each quarter of an hour, and such passwords are among the first ten.

NIST SP 800-63B-4 asks for 15 characters where a password is all that protects an account, as here, and for a list of passwords that are common, expected or known to have leaked, the name of the service and of the person among them. It forbids rules on which characters a password holds, since people answer them with `Password2026!`. OWASP ASVS 5.0 asks for the 3,000 most used passwords that the other rules would let through.

[zxcvbn](https://docs.rs/zxcvbn) estimates how many guesses reach a password, from words, names, dates, rows of keys and repeats. On its own it does not do, as trials on 2026-12-31 showed:

- **It lets in what people make up to please a rule.** Its total adds 10,000 times as many guesses for each part after the second. So `Password2026!!!` gets 3 of 4 points, for being three parts, and so did 2,982 of 3,000 like it: a common word, a year or a row of digits, and marks. To keep that total down, it also takes easy parts side by side for chance: it finds no word in `Password2026abcPassword`.
- **It does not know most long passwords that many people use:** it refuses 515 of the 3,000 most used ones of 15 characters or more. `30secondstomars` and `102030405060708090` pass.
- **It can take over half a second.** It looks up every part of a password once for each way to read it, and `4`, `@`, `1`, `!` and sixteen more characters may each stand for a letter. 100 characters full of them took it 520 to 670 ms, and `correct horse battery staple` 0.3 ms. Anybody could have sent such a password to sign-up.

Alternatives:

- **A list alone.** It has no end: `Password2027!!!` is not on it.
- **A service that knows the passwords that have leaked.** It knows far more than a list, and every sign-up would depend on it. That can come later, behind a port.
- **To keep 12 characters.** People then add three to what they had, which the other rules see through.

## Decision

**A new password has 15 to 128 characters, and is refused if it is easy to guess.** Signing up, resetting a password and changing it ask, over REST and GraphQL, and so does `bento seed`, for each of its accounts before it makes the first. Four things make it easy, whatever its capitals and accents ([guessable.rs](../../modules/identity/domain/src/guessable.rs)):

- **It is on a list of 3,000,** the most used passwords of 15 characters or more, whatever its marks: as it is, with up to four digits before or after it, or typed more than once.
- **It is made of what anybody could know:** the person's address and name, what the program is called (`Service::name`), and the address of the web app (`APP_WEB_URL`). These count for nothing, also backwards, with a `0` for an `o`, with `ue` for an `ü` or the other way round, with marks between the letters, or the last name first ([known_words.rs](../../modules/identity/domain/src/known_words.rs)). The rest has to be hard to guess by itself. So has the whole, where zxcvbn gets these words beside its own, since a short one may stand inside another word: `California2026!` without the `ali` of somebody called Ali looks like chance.
- **Fewer than 100 million guesses reach its parts,** where zxcvbn gives 3 points. Each part that zxcvbn finds counts once, and so does their order, but not what it adds for their number. What it takes for chance is read again by itself, and then in its letters, its digits and its marks. The limit can be no higher: `summer holiday 2026`, which #532 wants to pass, takes 140 million.
- **Its letters and digits are easy to guess by themselves,** with ten times as many guesses for each mark that it holds. So `p-a-s-s-w-o-r-d-1` is `password1`. They must be hard to guess too without what only makes them longer: each character several times in a row, as in `aabbccddeeffgghh`, or digits in turns with the letters, as in `p1a1s1s1w1o1r1d1`. And so must the password without the shift key: `1qaz@WSX` is `1qaz2wsx`.

**The work has a limit, and the limit a proof.** zxcvbn reads at most the first 24 characters, and fewer where many of them can stand for letters. [judged_part.rs](../../modules/identity/domain/src/judged_part.rs) says how many, in a contract ([ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)). Of the words that are known of somebody, the 100 longest count, since a request may bring more for a name. The slowest password that searches for slow ones found takes 6 ms. That would hold up other requests, so it runs where passwords are hashed, in turn with the hashes (`PasswordHasher::judge`).

**The answer says why:** still 422 `identity.weak_password`, with the length, or which of the reasons above it is, and a hint at what to do. It never repeats the password.

**Nobody has passwords judged without end.** The length is checked first, and then the attempt is counted, at a reset too. That one looks at the link before, without spending it: only who brings a link that works has a password judged, and tries another with the same link. The tries count at the link's user, 10 in a window, as many as changes (`AUTH_LIMIT_PASSWORD_CHANGE_PER_USER`), but apart from them: whoever holds a stolen session cannot use up what the owner needs for a reset.

**Signing in asks nothing.** Whoever has a password that would be refused now signs in with it as before. Its hash is made again when the settings of the hashes change, as for any other password. Until now, one that the rules had come to refuse kept its old hash.

**No flag and no setting:** it holds for everybody at once.

## Consequences

- An account that has a weak password keeps it, until a reset or a change. Nobody is told.
- A password that is easy to guess for another reason gets in: one that the person uses elsewhere and that has leaked, a saying in a language of which zxcvbn has no words, or several easy things in a row that only belong together, such as `MondayTuesdayWednesday`. zxcvbn knows English words, and names.
- So does one that looks easy, and takes as many guesses as `summer holiday 2026` by this measure, such as `hello world 2026!`. There will always be one more way to dress up an easy password, and each that the rule sees through makes every password slower to judge. So it learns another only when people are found to use it. What it lets in still meets the limits on attempts, and a slow hash.
- A few good passwords are refused, and the person takes another one. Of 61,000 made at random, from three to five words, from 15 to 24 characters or as UUIDs, it was one.
- While the counts of attempts cannot be read, a reset fails, as a change does.
- The domain crate takes in zxcvbn, which does no I/O, but reads the clock for which year it is, since a recent year is an easy guess. It makes the program 1.2 MB larger, most of it lists of words and names. It takes in unicode-normalization too, for the accents.
- A new release of zxcvbn may judge otherwise, and may take longer for something else. The tests hold passwords that must pass, that must not, and that took long.
- zxcvbn may find other parts in the same password from one call to the next. So a part counts for as many guesses however it was found, and the answer stays the same: it did for each of 17,000 passwords that are made to be near the limit, judged nine times each.
- The list says which passwords were used most in the leaks up to 2015. It holds fingerprints, the first 64 bits of SHA-256, since many of the passwords are obscene, or somebody's name. This made it, from [SecLists](https://github.com/danielmiessler/SecLists) (MIT licence):

  ```sh
  list=https://raw.githubusercontent.com/danielmiessler/SecLists/f79c915b715cd42f08358999605e04fa0874dfe3
  curl -fsS "$list/Passwords/Common-Credentials/xato-net-10-million-passwords-1000000.txt" |
    tr A-Z a-z | LC_ALL=C awk 'length >= 15' | LC_ALL=C tr -d '[:punct:] ' |
    LC_ALL=C awk 'length && !seen[$0]++ && ++n <= 3000' |
    while IFS= read -r used; do printf %s "$used" | sha256sum | cut -c 1-16; done |
    LC_ALL=C sort > modules/identity/domain/src/common_passwords.txt
  ```
