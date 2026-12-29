# 0061. Scan every commit for secrets with Betterleaks

- Status: accepted
- Date: 2026-12-13
- Amended by [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md): a pull request from a fork gets the scan too, from `fork.yml`, on each of its pushes for which GitHub starts a run

## Context

A secret in a commit is public once the commit is pushed: anyone can read the repository, and its history keeps what a later commit deletes.

GitHub's secret scanning and push protection, on here, refuse a push that holds a secret of a pattern GitHub knows: mostly the tokens and keys that services issue. They miss the rest:

- a private key;
- a password in a connection string;
- a credential in no issuer's format.

GitHub's non-provider patterns cover some of those, and they are off here. Nothing checks a commit before it is made.

Betterleaks is a secret scanner, under the MIT licence, maintained by the people who made Gitleaks. It finds tokens, keys and passwords by pattern, keyword and entropy, and 1.10.1 has 466 rules of its own.

On 2026-12-13, it read this repository's 256 commits with those rules, in under a second, and reported 53 findings. Not one was a secret:

- the development services' password, `bento`;
- placeholders in URLs and examples;
- passwords that tests and the README send;
- words that its generic rules read as passwords, such as `String!` in the GraphQL schema.

## Decision

- **A new workflow, [`secrets.yml`](../../.github/workflows/secrets.yml), runs Betterleaks 1.10.1 from its image, pinned by digest, in its one job, Secrets**, on every push to a branch other than `main`, and from `ci.yml` on `main`. It runs whatever the change, since a secret can be in any file, and it fails on any finding.
- **No push stops a scan.** The job is not one of `commit.yml`, whose run the next push to its branch stops: a push that replaced the branch's commits, as a force push does, would leave those it replaced unscanned, though they were public once pushed. `secrets.yml` has no concurrency group, so each push's run reads its commits to the end.
- **It reads every commit of the pushed commit's history, not only the branch's**:
  - a commit deleted from a branch stays in the history that it pushed;
  - a change to the rules is checked against every commit;
  - the whole history takes under a second.
- **Its rules are Betterleaks' own. [`.github/betterleaks.toml`](../../.github/betterleaks.toml) allows only values that are no secret**, each by its exact text, for the one rule that reports it. A new allowed value needs the maintainer's agreement. A test takes a password from the shared constants, rather than writing a new one.
- **It redacts each secret it reports (`--redact`)**, since anyone can read the log. It never checks a finding with the service that issued it (`--validation`), which would send the secret there from CI.
- **A pre-commit hook, which [CONTRIBUTING.md](../../CONTRIBUTING.md#keep-secrets-out-of-commits) installs, runs the same scan on what each commit adds**, from the same image, before the commit is made. It reads the settings from the index that the commit is made from, as the job reads them from the commit, so that an allowance that is not staged cannot let a staged secret through. It needs Docker, and each contributor installs it. Git installs no hook from a repository, and a hook that a branch could change would run that branch's code on every commit.
- **Secrets becomes a required check of the `main` ruleset** once it has passed on `main`. From then on, a release also needs it: `release.yml` refuses a commit whose push run of `ci.yml` did not pass each check that the ruleset requires ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).

## Consequences

- **A secret in a pushed commit fails its branch's checks.** By then it is public. Rotate it first, then take it out of the branch's history before it merges.
- **A secret that reaches `main` stays in its history**, which the ruleset keeps from being rewritten, and fails every branch. Rotate it, then allow it in `betterleaks.toml` by its commit (`commits`) and its rule, with the maintainer's agreement.
- **A value that is no secret fails the job too.** Allow it as above, or take it from the shared constants.
- **The job reads `betterleaks.toml` from the commit it checks, and the hook from the commit it makes**, so a branch can allow its own secret. The change shows in its diff, as a change to any check does.
- **Each push's scan runs to its end**, even once a later push has replaced its commits, at the cost of a checkout of the history and about a second of scanning.
- **Betterleaks' image is updated by hand**, in `secrets.yml`, in CONTRIBUTING.md's hook and in the command of [`.github/AGENTS.md`](../../.github/AGENTS.md#commands).
  - A new release may add rules, and so new findings. Its pull request's Secrets job runs them over the whole history: fix what they find there.
  - Betterleaks advises keeping a config of one's own rather than extending its rules, so that an upgrade cannot change them. Pinned by digest, they change only in that pull request.
  - A hook keeps the version it was installed with.
- **The command of `.github/AGENTS.md` and the hook mount the clone read-only**, and hand the container no token: Betterleaks only reads the history.
- **The scan reads only commits.** A secret kept out of the repository, in `.env`, which git ignores, or in a CI variable, is the project's to guard ([threat model](../product/threat-model.md)).
- **A pull request from a fork gets the scan only once its commits are pushed to a branch here**, as for every Commit check ([ADR 0045](0045-test-in-tiers.md)).
- **A project made from the template gets the workflow and its settings.** It adds Secrets to its required checks, and allows its own values that are no secret, as its development credentials and examples change. It keeps a value allowed for as long as its history holds it, even once its files no longer do: its first commit is the template's, which holds the template's credentials and examples, and `cargo xtask rename` leaves `b[e]nto` allowed for them.
