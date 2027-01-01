# 0236. Give the address of a document that a message names

- Status: accepted
- Date: 2026-12-31
- Amends [0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md): an eleventh rule, `no-repository-paths-in-messages`, refuses a message that names one of this repository's files by its path

## Context

When a server does not start, its message is often all that whoever runs it has. 26 messages of `framework`, `shared` and `modules` sent them to one of Bento's documents by its path, such as `docs/guides/encrypt-sensitive-data.md`, and two more to "the runbook". But a project that takes Bento as packages has no `docs/` ([ADR 0202](0202-start-a-project-from-a-recipe-that-each-release-holds.md)), and whoever runs a server may have its image and nothing else. On 2026-12-30, a project's server stopped, rightly, on rows that were not signed, and named two files that the project did not have (#516).

The checks give a document's address on GitHub where a project lacks the file ([ADR 0200](0200-give-a-project-the-checks-as-a-package.md)). A server cannot look, so it has to give the address always. Three versions of the document could be behind it:

1. **The one on `main`**, which [bento-rs.dev](https://bento-rs.dev/docs/) publishes too. It opens for every server until somebody moves the document. From then on, each server that is out sends its reader nowhere, and nobody can mend that. Until then, its steps are those of the newest code: its SQL may name a column, and its commands a word, that the server at hand does not know.
2. **The one of the commit that the server was built from.** It always fits, but no crate can tell which commit that is: Cargo does not say it of a package from git, the image is built without `.git`, and `GIT_COMMIT` is the project's own.
3. **The one of the release that the server is of**, at its tag. It fits, and it never moves. But `main` has the version of the last release until the next one raises it, so a server built between two releases gives the document of the one before.

## Decision

**A message gives the address at the release's tag, with the heading that it is about**, such as `https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/product/runbook.md#cybersecurity-procedure-selection`. What opens is about the server that says it, for as long as that server runs: only an admin can move or delete a release's tag ([RISK-09](../product/risks.md)). The checks give the same address, and so does `cargo bento new` to a project that takes a release.

**[`kernel::document!`](../../shared/kernel/src/document.rs) makes it as the crate that calls it is compiled**, from the `repository` and the `version` in that crate's `Cargo.toml`. It is a macro because only a macro reads its caller's manifest, and because `concat!` takes nothing but a literal. It is in the kernel because each crate with such a message depends on that already. `cargo xtask rename` needs no change: it puts a copy's own address in the root's `repository`, and a copy tags its releases `v<version>` too.

**Two checks keep it so:**

- **The ast-grep rule [`no-repository-paths-in-messages`](../../ast-grep/rules/no-repository-paths-in-messages.yml)** refuses the path of a file of this repository in any string of `framework`, `shared`, `modules`, `server` and `testing`, but for their tests', and an address that is written out. It says what to write instead. CI's Code patterns runs it on each push.
- **A test in [`xtask/src/documents.rs`](../../xtask/src/documents.rs)** looks up the file and the heading of each address, as [ADR 0089](0089-check-that-markdown-links-resolve.md)'s check does for a link. So whoever moves the document, or renames the heading, is told which message leads there. It runs for a change to the documents alone too.

**Code that a project copies names no document of Bento's**: that is `server` and `modules/orders`, by the [recipe](../../cargo-bento/template/recipe.toml). There the macro would give an address in the project's own repository. A message there says itself what to do. The rule refuses a path in it, and a test of `cargo-bento` the macro.

## Consequences

- **Two kinds of server may give an address that does not open.** One built from a commit after a release, off `main` or with `--rev`, gives it at that release, where a newer document is not found, and one that changed since reads as it was. One whose version has no tag yet, as a renamed copy's before its first release, gives one that is not found at all. Accepted: a deployment runs a release, and whoever builds from a commit has that commit's files, at the path that ends the address.
- **The text of such a message changes with each release.** Whatever looks for it in a log, such as an alert, looks for the words before the address.
- **A copy of this repository that deletes `docs/product/`** keeps `runbook.md`, or gives the messages that lead there another place: the test names each. [The guide](../guides/new-project.md#5-make-it-yours) says so.
- **Nothing checks the messages that a project writes itself.** It has no ast-grep rules, and it knows what its readers have. Bento's messages were checked here before they reach it.
