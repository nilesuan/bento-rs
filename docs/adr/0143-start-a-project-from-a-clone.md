# 0143. Start a project from a clone, and have CI know Bento's repository by its program's name

- Status: accepted
- Date: 2026-12-26
- Amends [0106](0106-generate-modules-and-use-cases-from-templates.md): CI's step runs where the program has Bento's name, and no longer where GitHub marks the repository as a template
- Amended by [0202](0202-start-a-project-from-a-recipe-that-each-release-holds.md): a project starts with `cargo bento new`, and with a clone only where it is to own Bento's code and change it

## Context

A project started with GitHub's **Use this template**, which works only for a repository that its owner marks as a template. CI went by the same mark. Format and lint ends by checking a copy renamed to `my-api`, and Tests without services by trying the commands that write a module and a use case, but only in a repository with the mark (`github.event.repository.is_template`): a project's own has none, and skips both.

Bento is a framework now ([ADR 0134](0134-plug-modules-in-through-one-trait.md)), and its repository has lost the mark: CI still found it on 2026-12-25 at 22:29Z, and it was gone when next read, on 2026-12-26 at 00:15Z. So the button and `gh repo create --template` no longer worked, and the next change would have skipped the two steps without a word, since a skipped step fails nothing. Until `cargo bento new` writes a project ([ADR 0117](0117-ship-bento-as-packages.md)), a project still starts as a copy of this repository.

What can tell this repository from a project's:

- **GitHub's mark**, as before. Whoever changes it for a reason of their own switches two checks off, and nothing says so.
- **The repository's address.** `cargo xtask rename` rewrites the name in it, so in a project of the same owner the condition would hold for the project, and in a fork of Bento it would not hold.
- **The program's name** in `server/Cargo.toml`, which `cargo xtask rename` changes, and which xtask's own tests go by already.

## Decision

- **CI goes by the program's name.** What changed, the job that the others wait for, reads it, and both steps run where it is Bento's. The workflow writes that name as `b[e]nto`, which the rename leaves as it is, as `.github/betterleaks.toml` does.
- **A project starts from a clone, with a history of its own**, in the [guide](../guides/new-project.md#1-create-the-repository)'s one command. Its first commit is the copy as it came, and names the commit of Bento that it was made from. GitHub's template kept no such note, and the changelog says what to port by the commit that a project was made from. It is pushed at once, as the template did it, since REST compatibility, `cargo xtask migrations` and `cargo xtask affected` compare what follows with it. CI skips that push (`[skip ci]`): Bento's own CI has checked the commit.

## Consequences

- No setting of GitHub's decides whether a check runs. If the mark comes back, nothing here changes.
- Both steps now run in a fork of Bento too, whose pushes skipped them before, so a contributor who turns on Actions there learns sooner what a change breaks.
- They would run in a project that keeps the name `bento` for its program.
- What makes a project is in the guide, and in no button: whoever starts one needs git and an empty repository, on GitHub or elsewhere.
