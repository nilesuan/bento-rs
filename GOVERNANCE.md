# Governance

Who decides what in bento-rs, how, and what happens when people disagree.

In short: bento-rs has one maintainer, who has the last word on everything in this repository. Coding agents do most of the work on the maintainer's behalf, by rules that checks enforce in part. Anyone may report a problem, propose a change, or send one. Someone else can take over if the maintainer can't go on ([below](#if-the-maintainer-is-away)).

## Roles

| Role | Who has it | What they do |
| --- | --- | --- |
| Maintainer | [@nilesuan](https://github.com/nilesuan) | Owns the repository. Sets the direction and the [roadmap](docs/product/roadmap.md); decides what a release holds and when it is made; answers [vulnerability reports](SECURITY.md); holds the repository's access, settings and secrets; sets the rules that coding agents follow, and answers for what they do |
| Coding agents | Claude, which the maintainer starts. It acts on GitHub through the maintainer's account, or, where a mention there started it, as the Claude GitHub App | Write most changes, with their tests and documents. Review each pull request, whoever wrote it, and merge it once it passes ([workflow](CONTRIBUTING.md#workflow)). What they may do, and what stops them, is in [AI-assisted delivery](docs/product/ai-assisted-delivery.md) |
| Contributors | Everyone who opens an issue or a pull request | Report problems, propose changes, and send them as [CONTRIBUTING.md](CONTRIBUTING.md) says |
| Community Moderator | The maintainer | Receives reports under the [code of conduct](CODE_OF_CONDUCT.md), and acts on them |

## How decisions are made

- **What to work on:** the maintainer decides, from the roadmap and the [open issues](https://github.com/nilesuan/bento-rs/issues), and security comes first. A proposal is an issue that says what it is for, and how to know that it works.
- **Whether a change goes in:** a pull request merges once every required check has passed, and a reviewer that did not write it has found nothing in its final commit that must be fixed first. GitHub refuses one whose checks have not passed, and lets nobody around that, the maintainer included, for as long as the ruleset of `main` says so. But a change to the workflows can skip a check, and whoever may push could have a workflow of their own report one as passed ([ADR 0141](docs/adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md#consequences)). The review is a rule: GitHub does not require one.
- **What shapes the architecture:** a [decision record](docs/adr/README.md) gives the problem, the options and the choice, and merges with the change. A later record replaces it; nobody edits the decision away.
- **What waits for the maintainer,** whoever wrote it:
  - a release: its version tag, its notes on GitHub, and its security advisories;
  - the repository's access, settings and secrets, and how releases are built and signed;
  - a pull request from a fork: the maintainer reads it, its workflows first, before its checks run where GitHub asks for an approval, and before it merges, since the checks are those that it defines itself;
  - any change to a [proved contract](AGENTS.md#rules) that is on `main`;
  - an exception for a security check, other than for a CodeQL alert in code that is compiled only for tests;
  - a crate under a license that no crate here has had yet;
  - a change that the agent who would merge it rates as a high risk;
  - the license, the code of conduct, and this page.

  A coding agent does one of these only when the maintainer asks for that step.

## When people disagree

Say so where the change is discussed, in its issue or its pull request, with the reason. If that does not settle it, the maintainer decides there. A decision can be opened again by anyone who brings something new, such as a case that fails, a measurement, or a need that nobody had named.

How people treat each other is not decided this way: the [code of conduct](CODE_OF_CONDUCT.md) says what to do.

## If the maintainer is away

Someone whom the maintainer trusts has had access of their own to this repository since 2026-12-26, to take over if the maintainer can't go on. From their own GitHub account they can:

- create, answer and close issues;
- merge a change once its required checks have passed;
- [make a release](docs/product/build-and-deployment.md#make-a-release): they may push its version tag, and the images are signed without a stored key, so there is no key or password to hand over.

While the maintainer can't go on, they decide what otherwise [waits for the maintainer](#how-decisions-are-made). Until then, it waits for the maintainer as before.

Some things still take the maintainer's own account: the repository's settings and access, reading the reports that people send in private, and publishing advisories. So whoever takes over first names another way to send a report, in [SECURITY.md](SECURITY.md), the [code of conduct](CODE_OF_CONDUCT.md) and the link of the [New issue page](.github/ISSUE_TEMPLATE/config.yml), and says there that nobody reads GitHub's own form, which stays open. Should the settings have to change as well, the [MIT License](LICENSE) lets them, as it lets anyone, carry the code on in a repository of their own.

What was made from bento-rs keeps working either way: a project holds its own copy of the code, or takes it from this repository, by the tag of a release. The tags and the published images stay where they are for as long as the maintainer's account exists, to which they belong, as this repository does. What is left of the risk is [RISK-06](docs/product/risks.md#risks).
