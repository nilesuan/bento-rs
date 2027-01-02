# 0233. Check a change with one command

- Status: accepted
- Date: 2027-01-02

## Context

CI checks a change in 19 jobs of `commit.yml`, `pull-request.yml` and `secrets.yml`, and in five more of CodeQL, DAST, cargo-mutants and the load tests, and starts only those that the change can affect ([ADR 0022](0022-check-what-a-change-affects.md)). To do the same before a push took more than ten commands, from three documents, with the right packages, and seven tools at the versions that the workflows name. The definition of done gave three of those commands, and a person or a coding agent who ran them heard of the rest from CI: the docs' warnings, the workflows, the licences, ast-grep's patterns, the secrets and the REST comparison (#536). A project that `cargo bento new` makes had such a list of its own, for its smaller CI.

Three ways to close it were weighed:

1. **Run the workflows on the developer's machine**, as [act](https://github.com/nektos/act) does. It runs what CI runs by definition. But it takes Docker and large images, compiles in them from nothing, and runs the jobs that no laptop should, such as the five minutes of fuzzing.
2. **Read the commands out of the workflows and run those.** Nothing to keep in step, but a script in a workflow is written for one: it reads GitHub's variables, asks `xtask` itself, and downloads tools for Linux.
3. **List the checks in `xtask`, and have a test compare the list with the workflows.** The command decides how each check is best made on a developer's machine, and the test sees to it that none is missing.

## Decision

**`cargo xtask check` makes the checks that CI would make of a change**, one after another, and ends with a table: each check, how it went, how long it took, and the command that makes it alone. It goes on once one has failed, so one run shows everything that is wrong. [`xtask/src/check.rs`](../../xtask/src/check.rs) holds two lists: `CHECKS`, what it makes, each with CI's own command, which is what it runs; and `LEFT`, what it leaves to CI, with the reason, such as the image, the fuzz targets and the two projects that CI makes.

**A test compares the two lists with the workflows that start for a change, and with the CI of a new project.** It reads each script for its commands, whatever stands before them, such as `if`, `&&` or a loop. A job, a command, an action or a called workflow that neither list has fails the test, and so does one that a list has and CI has not. The message says which line to add.

**The change is what the working tree has and `origin/main` has not**: commits, edits that are not committed, and files that Git does not know yet. CI checks what is committed, so the report names what is not. `--base` is for a project that builds its releases from another branch. A branch that is stacked on another one is compared with `main` too, as CI does ([ADR 0027](0027-merged-means-on-the-default-branch.md)). [`affected`](../../xtask/src/affected.rs) says which packages it can affect, and only those are checked. CI checks every package where a change touches what `xtask` is built from, since such a change could have `xtask` say anything ([ADR 0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)). That guards `main` from whoever wrote the change, and whoever runs the command on their own machine has no reason to fool themselves. So it checks less there than CI does, and says so. `--all` checks everything.

**A tool runs at the version that the workflows name, or not at all.** The version is read from the workflow, where Dependabot or a person raises it, so nothing else has to follow. Another version may find more than CI's, or less, and either would mislead. Where CI runs a tool from an image, and that image is on the machine, by its digest, it takes the tool's place, without a network: the folder that it reads may hold an `.env`. Shellcheck, which only helps Workflow lint to read the scripts, counts at any version, since no workflow names one.

**What sees less than CI's check says so.** Zizmor runs offline, since its other audits would hand GitHub the token of whoever runs it, and Betterleaks reads commits, and so nothing that is not one yet. Their rows say "in part", and what they leave out, as does the row of the migrations where there is no base to compare with.

**What could not run is no failure.** With no tool, no service and no other Rust installed, the command still runs, names each check that it did not make, and says what it takes: the command that installs the tool at that version, or the one that starts the service. It exits 1 only if a check that ran failed, since CI makes the rest, and nobody should have to install seven tools to trust an exit code. It installs no tool by itself, but for Verus, which `cargo xtask prove` has always downloaded for its first proof. The journeys need Docker and an image of Hurl, so they run once `cargo xtask journeys` has pulled it.

**`--fix` first formats the code and writes the API's snapshots**, then checks. It names the snapshots that changed: they are the API's contract, for a person to read before they commit it. `SNAPSHOTS`, beside the other lists, has what it writes.

**A project gets it with the checks that it takes as a package** ([ADR 0200](0200-give-a-project-the-checks-as-a-package.md)). It reads the project's own workflows: what the project's CI does not make, such as the docs' warnings, is not made, a step that the project has added is named as left to CI, and so are its ignored tests of a service that Bento does not know. Where there is no `origin/main` yet, it checks everything.

**syn and proc-macro2 are optimised in debug builds**, as argon2 is. `xtask` parses every Rust file with them, to know which tests a change calls for and whether each use case asks, and took 9 s for it each time; now 3 s. It costs a build from nothing 20 s of one core.

## Consequences

- **A new job of CI takes a line in `xtask/src/check.rs`**, in the same pull request. A renamed step that `LEFT` names does too.
- **The test compares commands, not what a job does around them.** A workflow that sets another variable for a command, or runs it only sometimes, is for the review to notice. So is a check that a script writes in the shell's own words or with what it uses to prepare, such as `[ -s report ]` or `git ls-files`, beside commands that the lists have; a job that has nothing else is named. Of a command behind a `|`, the filters, such as `grep`, count as no check.
- **A green run promises less than green CI**: CI has Linux, a clean checkout, the tools and every service. The last lines say what was left out.
- **The checks run one after another, not at once**, since most of them compile, and would wait for each other in Cargo's build folder.
- **The integration tests run where their services are**: Postgres where `DATABASE_URL` says, and the others where something answers on their ports. They write to what they find, as they always have, and the table says where that is. Another program on such a port fails them.
