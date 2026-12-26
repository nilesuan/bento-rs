# 0158. Refuse in the pin check a blank that YAML reads otherwise, and a reference that is not ASCII

- Status: accepted
- Date: 2026-12-26
- Amends [0075](0075-check-that-workflows-pin-what-they-run.md) and [0156](0156-let-install-action-fall-back-to-nothing.md)

## Context

The pin check of [ADR 0075](0075-check-that-workflows-pin-what-they-run.md), in [`xtask/src/workflows.rs`](../../xtask/src/workflows.rs), reads the workflows line by line with Rust's `trim` and `is_whitespace`, which take all of Unicode's white space for blanks. YAML takes only spaces and tabs. So a `uses:` whose full commit a no-break space, U+00A0, follows passed the check, which trimmed the space away, while YAML reads the reference with the space in it: PyYAML reads `uses: x@<commit>` and U+00A0 as `'x@<commit>\xa0'`. That is not a commit but the name of a tag or a branch, which git allows (`git check-ref-format` passes it) and which whoever can push to the repository can make and move. Whether GitHub looks such a reference up, or trims it first, was never tried: the check takes the lookup as possible. The same held for U+2003, U+3000 and the rest of Unicode's white space that the check did not already refuse as a line break, in a step's `uses:`, a job's, and a `docker://` image's digest (#465).

The reviews of PR 459 (#386) found two more characters that the check read otherwise than YAML readers do:

- A byte order mark, U+FEFF, at the start of a line after the first. The check read it as part of the line, at indent 0, but libyaml (0.2.5) skips it and reads the rest of the line where it stands: below `- name: Install`, a line of U+FEFF, seven spaces and `uses: owner/repo@main` is a key of that step, which then runs `owner/repo@main`. PyYAML and YamlDotNet read the mark as part of a key at the top level instead.
- A no-break space before `#`. The check started a comment after any white space, where YAML starts one only after a space or a tab, so `x`, U+00A0 and `# y` is one value for YAML.

The review of this change found one more: a NUL, U+0000, before a key. YamlDotNet, from 8.1.2 to 16.3.0, skips it where a token may start, so `- `, a NUL and `uses: owner/repo@main` is a step that runs `owner/repo@main`, and a NUL before a job's `uses:` hides the job's. PyYAML, libyaml and YamlDotNet 5.3.0, the version that GitHub's runner pins, refuse it. The check read the NUL as part of a key that it did not know, and passed it. Which YAML reader GitHub uses when it reads a workflow to start a run was not tried.

Since PR 459, on `8ea7336`, `cargo xtask architecture` refuses the lines of the first three forms, through the install check of [ADR 0156](0156-let-install-action-fall-back-to-nothing.md), which refuses them in every workflow so as to read its own steps right. The pin check itself still passed them, and stood on another check, which a project may change or take out.

The names of owners and repositories on GitHub, and of images, commits and digests are ASCII. Past the check of blanks, a reference that holds another character, such as a Cyrillic `а` in `аctions/checkout` or a zero-width space, which is no white space, names no repository or image, or names a path at a pinned commit, or fails the check's test of a commit or a digest: it runs nothing that is not pinned. But a reviewer reads it as what it looks like, and the check passed it when the rest had the form of a pinned reference.

## Decision

- **The pin check refuses a file with a line that holds white space other than a space or a tab, a control character other than a tab, or a byte order mark after the file's start**, before it reads anything else, as it refuses a line break other than a line feed. The refusal names the line and the character, and says to take it out or write a space, a tab or a line feed in its place, so that a `uses:` names its full commit or digest alone. A line break other than a line feed is white space too: on such a line, the check says only what it says of the line break.
- **One function, `workflows::misread_character`, says which characters, for the pin check and the install check of ADR 0156**, which so refuses a control character too. Each check refuses such a line on its own, so that neither stands on the other being run: `cargo xtask architecture` reports the line once for each.
- **As hardening, the pin check refuses a reference to another repository or an image that holds a character that is not ASCII**, and names the character, so that what a reviewer reads is what runs, letter for letter. A path in this repository, `./…` or `$/…`, names the repository's own files, which review reads, and passes as before.

## Consequences

- No workflow of the repository changes: none holds such a line or such a reference.
- A workflow that holds one fails `cargo xtask architecture`, and so `cargo test`, until the character is taken out. An editor or a tool that writes a no-break space, a control character, or a byte order mark at the start of a line, has its line refused.
- An action or a reusable workflow at a path that holds a character that is not ASCII, in its repository, can no longer be named. None of the repository's workflows names one.
