# 0061. Scan every commit for secrets with Betterleaks

- Status: accepted
- Date: 2026-12-13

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

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:5b62540a0840e64381fccd18aceb2d8f86839c70967698e1afa6f0d58c4f901c -->

- **A new job of [`commit.yml`](../../.github/workflows/commit.yml), Secrets, runs Betterleaks 1.10.1 from its image, pinned by digest**, on every push, as Workflow security runs zizmor ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)). It runs whatever the change, since a secret can be in any file, and it fails on any finding.
- **It scans added lines in patches for all commits reachable from the pushed commit**, including commits on merged branches. Merge patches compare the result with the first parent, so additions made during conflict resolution are scanned too. One pass forces text patches to inspect lines in files with NUL bytes; the other keeps Git's binary classification so Betterleaks can open supported archives. These passes look for detectable patterns in patches and supported archives; they do not read every historical file in full or decode arbitrary binary formats.
- **Its rules are Betterleaks' own. [`.github/betterleaks.toml`](../../.github/betterleaks.toml) allows only values that are no secret**, each by its exact text, for the one rule that reports it. A new allowed value needs the maintainer's agreement. A test takes a password from the shared constants, rather than writing a new one.
- **It redacts each secret it reports (`--redact`)**, since anyone can read the log. It never checks a finding with the service that issued it (`--validation`), which would send the secret there from CI.
- **A pre-commit hook, which [CONTRIBUTING.md](../../CONTRIBUTING.md#keep-secrets-out-of-commits) installs, runs the same scan on what each commit adds**, from the same image, before the commit is made. It needs Docker, and each contributor installs it. Git installs no hook from a repository, and a hook that a branch could change would run that branch's code on every commit.
- **Secrets becomes a required check of the `main` ruleset** once it has passed on `main`. From then on, a release also needs it: `release.yml` refuses a commit whose push run of `ci.yml` did not pass each check that the ruleset requires ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).

<!-- /coderabbit-ai-generated:v1 -->

## Consequences

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:9bb6a1fd278155e2ec84ced10c3f55c0b93583d6b251f5f4f43f979ce7e66268 -->

- **A secret in a pushed commit fails its branch's checks.** By then it is public. Rotate it first, then take it out of the branch's history before it merges.
- **A secret that reaches `main` stays in its protected history**, so rotate or revoke it immediately. The Secrets job continues to fail on that history. Keep the check required and do not rewrite `main` or allow the exposed value. If delivery needs to resume, the maintainer decides whether to migrate to a clean successor repository initialized from a snapshot with the exposed value removed, with the same protections and required Secrets check before delivery resumes.
- **A value that is no secret fails the job too.** Allow it as above, or take it from the shared constants.
- **The job reads `betterleaks.toml` from the branch it checks**, so a branch can allow its own secret. The change shows in its diff, as a change to any check does.
- **Betterleaks' image is updated by hand**, in both scan steps in `commit.yml`, in CONTRIBUTING.md's hook and in the command of [`.github/AGENTS.md`](../../.github/AGENTS.md#commands).
  - A new release may add rules, and so new findings. Its pull request's Secrets job runs them over the whole history: fix what they find there.
  - Betterleaks advises keeping a config of one's own rather than extending its rules, so that an upgrade cannot change them. Pinned by digest, they change only in that pull request.
  - A hook keeps the version it was installed with.
- **The command of `.github/AGENTS.md` and the hook mount the clone read-only**, and hand the container no token: Betterleaks only reads the history.
- **The scan reads only commits.** A secret kept out of the repository, in `.env`, which git ignores, or in a CI variable, is the project's to guard ([threat model](../product/threat-model.md)).
- **A pull request from a fork gets the scan only once its commits are pushed to a branch here**, as for every Commit check ([ADR 0045](0045-test-in-tiers.md)).
- **A project made from the template gets the job and its settings.** It adds Secrets to its required checks, and replaces the allowed values when its development credentials or examples change, but keeps `b[e]nto`: its first commit is the template's, which holds the template's credentials, and `cargo xtask rename` leaves that value.

<!-- /coderabbit-ai-generated:v1 -->
