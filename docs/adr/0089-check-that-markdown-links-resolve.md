# 0089. Check in `cargo test` that the Markdown files' links resolve, anchors included

- Status: accepted
- Date: 2026-12-22

## Context

[docs/AGENTS.md](../AGENTS.md) asks that "Links are relative, and must resolve, anchors included." The docs, the decision records, the product's documents and the AGENTS.md files cite one another by anchor all the time, so a renamed heading or a moved file breaks links in files that the change does not touch. #269 found that only review kept the rule, on `main` at `0863c75`, on 2026-12-22:

- **xtask** checked that the root's AGENTS.md links to each other AGENTS.md and that each links back ([ADR 0031](0031-instructions-per-folder.md)). It compared those links alone, and dropped each anchor first.
- **No workflow** ran a link checker.

Every link resolved then. The check below reads 138 Markdown files there, and 3,163 links outside code, images aside: 2,832 relative ones, 2,799 inline and 33 link reference definitions, 611 of them with an anchor in a Markdown file. The throwaway scan that #269 cites found the same 2,799 inline links.

#269 weighed three options: none, leaving the links to review; a check in xtask, beside the AGENTS.md checks; or lychee in a workflow, offline, with `--include-fragments`, a new action to pin by commit ([ADR 0030](0030-pin-scan-and-sign-the-image.md)) whose anchor rules are its own. It proposed the check in xtask.

## Decision

- **`cargo xtask architecture` checks each relative link of each Markdown file**, in [`xtask/src/links.rs`](../../xtask/src/links.rs), beside its checks of the AGENTS.md files and the workflows. `xtask/tests/architecture.rs` runs it, so `cargo test` does too.
- **It reads the files that git tracks, and the new ones it does not ignore**, as `git ls-files --cached --others --exclude-standard` lists them. A link must name one of those files, or a folder that holds one, so a link to an ignored file, such as `.env` or `SCRATCH.md`, fails, as it would on GitHub, and a new file is checked before it is added. Where git cannot list them, as in a copy of the tree without its `.git`, it reads every file of the working tree but `.git`, `target`, `node_modules` and other checkouts, so that `cargo test` still runs there. When the workspace is in a folder of its repository, as `cargo xtask affected` allows, it reads the workspace's Markdown files, and a link may name any file of the repository, from the repository's root, as on GitHub.
- **It reads inline links, `[text](target)`, and link reference definitions, `[label]: target`, outside fenced code, code spans and HTML comments**, as GitHub does. It skips images; a target with a scheme, such as `https:` or `mailto:`, or that starts with `//`, which only the network could check; and an anchor on a file that is not Markdown, such as a line's, `#L10`. A line whose target is followed by text that is no title, such as a citation, `[1]: RFC 6749`, is text, as GitHub shows it, and no definition.
- **A path is read as GitHub reads it**: from the folder of the file that holds the link, or from the repository's root when it starts with `/`, with `%` escapes decoded and a query, `?…`, left out. An anchor after a query is not checked: `README.md?plain=1#L3` names a line of the file's source. It must name a file or a folder of the repository; one that climbs above the root is refused.
- **An anchor must be one that the Markdown file it names has**: one that GitHub makes for a heading, or one that an `<a id>` or an `<a name>` sets. GitHub makes a heading's anchor from its text, as it shows it: in lower case, without punctuation but `-` and `_`, and with each space a `-`. A heading whose anchor an earlier one has takes `-1`, then `-2`. An anchor alone, `#…`, names one of the file that holds it.
- **Each refusal names the file, the line and the link**, says why it fails, that it leads nowhere or opens the file at its top, and how to fix it: where its path starts from, or the nearest anchor that the file has.
- **It adds no dependency.** It reads what CommonMark needs for this, fences, code spans, HTML comments, links, definitions, headings, ATX and setext, and the entities in them, by hand, as the workflows' check reads YAML.

## Consequences

- A change that breaks a link, or renames a heading or moves a file that a link names, fails `cargo test` and `cargo xtask architecture`, with each link that it broke. In CI, Tests without services runs it whenever a branch's change affects a package. A change to a Markdown file outside every package, which affected none, now affects `xtask` alone, as a change to an AGENTS.md file does, so a branch that changes only the docs runs the check too, but neither fuzzing, the image nor the minimum Rust version ([`affected.rs`](../../xtask/src/affected.rs)). This amends [ADR 0022](0022-check-what-a-change-affects.md). A branch that deletes or moves another file outside every package, which a link names, such as `docker-compose.yml`, still affects no package, so the check catches that link on `main`.
- The check reads Markdown the way the repository writes it, not as a CommonMark library would. Where it reads a file differently from GitHub, it refuses rather than passes: a setext heading of more than one line, or a heading in a quote or a list, makes no anchor for it, a heading with a named HTML entity other than `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;` and `&nbsp;`, or with a decomposed accent, makes another, and a link in an indented code block is checked. None of these is in the repository. A refusal names the link, and the check can learn the case: never let the link through instead.
- A link's case must match the file's and the anchor's, as on GitHub, also on a file system that ignores case.
- Not checked: external links, which need the network; images; links in HTML, `<a href>`; and anchors on files that are not Markdown.
- Built, `cargo xtask architecture` ran in 0.4 seconds on a developer's machine, the check included, on 2026-12-22.
- A project made from an earlier commit copies `xtask/src/links.rs`, adds `pub mod links;` to `xtask/src/lib.rs` and `violations.extend(crate::links::check(root));` to `check` in `xtask/src/architecture.rs`, and fixes each link that the check then names. So that CI checks a change to the docs alone, it copies `owner` from `xtask/src/affected.rs`, with the tests that change with it, which would otherwise fail: in that file, `markdown_files_affect_only_the_check_of_their_links`, and `files_outside_every_package_affect_nothing`, `the_image_has_files_of_its_own` and `the_fuzz_targets_have_files_of_their_own`, which name no Markdown file now; in `xtask/tests/affected.rs`, `a_change_to_the_docs_checks_their_links_alone`, which replaces `a_change_to_the_docs_checks_nothing`.
