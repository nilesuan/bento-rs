# 0089. Check in `cargo test` that the Markdown files' links resolve, anchors included

- Status: accepted
- Date: 2026-12-23
- Amended by [0139](0139-pass-over-uploads-in-the-checks-of-the-working-tree.md): where git cannot list the files, the check passes over the root's `data` too, where a server that runs from the checkout keeps what people upload
- Amended by [0191](0191-test-the-package-that-makes-projects-with-every-change-that-affects-a-package.md): a change to a Markdown file outside every package runs `cargo-bento`'s tests too, which read the repository's files

## Context

[docs/AGENTS.md](../AGENTS.md) asks that "Links are relative, and must resolve, anchors included." The docs, the decision records, the product's documents and the AGENTS.md files cite one another by anchor all the time, so a renamed heading or a moved file breaks links in files that the change does not touch. #269 found that only review kept the rule, on `main` at `0863c75`, on 2026-12-22:

- **xtask** checked that the root's AGENTS.md links to each other AGENTS.md and that each links back ([ADR 0031](0031-instructions-per-folder.md)). It compared those links alone, and dropped each anchor first.
- **No workflow** ran a link checker.

Every link resolved then.

#269 weighed three options: none, leaving the links to review; a check in xtask, beside the AGENTS.md checks; or lychee in a workflow, offline, with `--include-fragments`, a new action to pin by commit ([ADR 0030](0030-pin-scan-and-sign-the-image.md)) whose anchor rules are its own. It proposed the check in xtask.

Such a check can read Markdown by hand, as the workflows' check reads YAML, or with a library. A reader written by hand came first. Its review found a dozen kinds of Markdown that it read otherwise than GitHub does, and some hid a broken link: after a backtick that nothing closes, it skipped the links of the next items of a list.

## Decision

- **`cargo xtask architecture` checks each relative link of each Markdown file**, in [`xtask/src/links.rs`](../../xtask/src/links.rs), beside its checks of the AGENTS.md files and the workflows. `xtask/tests/architecture.rs` runs it, so `cargo test` does too.
- **`pulldown-cmark` reads the Markdown**, with the tables and footnotes that GitHub adds to it, so a link here is what GitHub shows as one: none in code, in an HTML comment or in the text of an image. `unicode-properties`, which the lock file already held, tells which characters GitHub keeps in an anchor. Only xtask depends on either, so neither is in the image.
- **It reads the files that git tracks, and the new ones it does not ignore**, as `git ls-files --cached --others --exclude-standard` lists them. A link must name one of those files, or a folder that holds one, so a link to an ignored file, such as `.env` or `SCRATCH.md`, fails, as it would on GitHub, and a new file is checked before it is added. Where git cannot list them, as in a copy of the tree without its `.git`, it reads every file of the working tree but `.git`, `target`, `node_modules` and other checkouts, so that `cargo test` still runs there. When the workspace is in a folder of its repository, as `cargo xtask affected` allows, it checks the links of the workspace's Markdown files, and a link may name any file of the repository, from the repository's root, as on GitHub.
- **It checks each inline link, `[text](target)`, each link reference definition, `[label]: target`, and each `<a href="target">`.** It skips images; a target elsewhere, `https://…`, `//…` or `mailto:…`, which only the network could check; and an anchor on a file that is not Markdown, such as a line's, `#L10`.
- **A path is read as GitHub reads it**: from the folder of the file that holds the link, or from the repository's root when it starts with `/`, with `%` escapes decoded and a query, `?…`, left out. An anchor after a query is not checked: `README.md?plain=1#L3` names a line of the file's source. The path must name a file or a folder of the repository; one that climbs above the root is refused.
- **An anchor must be one that the Markdown file it names has**: one that GitHub makes for a heading, in Markdown or in HTML, or one that an `<a id>` or an `<a name>` sets. GitHub makes a heading's anchor from its text, as it shows it: in lower case, without punctuation but `-` and `_`, and with each space a `-`. A heading whose anchor an earlier one has takes `-1`, then `-2`. An anchor alone, `#…`, names one of the file that holds it.
- **Each refusal names the file, the line and the link**, says why it fails, that it leads nowhere or opens the file at its top, and how to fix it: where its path starts from, the nearest anchor that the file has, or, for a line named as an editor names it, `main.rs:12`, `main.rs#L12`.

## Consequences

- A change that breaks a link, or renames a heading or moves a file that a link names, fails `cargo test` and `cargo xtask architecture`, with each link that it broke. In CI, Tests without services runs it whenever a branch's change affects a package. A change to a Markdown file outside every package, which affected none, now affects `xtask` alone, as a change to an AGENTS.md file does, so a branch that changes only the docs runs the check too, but neither fuzzing, the image nor the minimum Rust version ([`affected.rs`](../../xtask/src/affected.rs)). This amends [ADR 0022](0022-check-what-a-change-affects.md). A branch that deletes or moves another file outside every package, which a link names, such as `docker-compose.yml`, still affects no package, so the check catches that link on `main`.
- On 2026-12-23, on `main` at `41651ef`, it found the links and the anchors that `cmark-gfm` 0.29.0.gfm.6, GitHub's own reader, and `github-slugger` 2.0.0, which makes GitHub's anchors, find: in the repository's 165 Markdown files, with 3,526 relative links and 967 headings, and in 1,302 others of a developer's machine, with 3,598 and 24,511. It checks a definition that no link uses too, which GitHub does not show. Of 90,800 random documents, it read 3,635 otherwise, by something rare or broken: a table right under a line of text, `--` inside an HTML comment, a tag that nothing closes. GitHub also adds a footnote's number to the anchor of a heading that cites it, which the check does not. When it refuses a link that works on GitHub, teach it the case: never let the link through instead.
- A link's case must match the file's and the anchor's, as on GitHub, also on a file system that ignores case.
- Not checked: external links, which need the network; images; and anchors on files that are not Markdown.
- A project made from an earlier commit takes the check as the [changelog](../../CHANGELOG.md) says, and fixes each link that it then names.
