# 0060. Score the supply chain with OpenSSF Scorecard

- Status: accepted
- Date: 2026-12-13
- Amended by [0157](0157-let-scorecard-skip-an-accepted-advisory-until-a-date.md): an advisory that the Vulnerabilities check counts, with no fix to take, may be skipped in `osv-scanner.toml` until a date, where its alert was fixed or dismissed

## Context

The checks of each push hold what a change does to the code and to the workflows ([ADR 0045](0045-test-in-tiers.md), [ADR 0059](0059-check-the-workflows-security-with-zizmor.md)). None of them sees how the repository is kept over time: its branch protection, whether its releases are signed, whether its dependencies are kept up to date, whether it has a security policy, fuzzing and static analysis, and what each workflow's token may do. Nothing reported those together, or showed them to someone deciding whether to build on the template.

OpenSSF Scorecard checks those practices and scores each from 0 to 10. Its action, ossf/scorecard-action, scores the default branch, publishes the results to api.scorecard.dev, from which its badge and its viewer read them, and can upload them to code scanning.

A score is not a pass or a fail, and some of its checks measure what no pull request changes, such as how many people review. So a required check on it would hold pull requests on what they do not touch.

## Decision

- **A workflow of its own, [`scorecard.yml`](../../.github/workflows/scorecard.yml), runs ossf/scorecard-action 2.6.0 on each push to `main`, and weekly.** GitHub starts no workflow when a ruleset changes, so the weekly run brings the repository's settings up to date. It is no required check.
- **It runs only in a public repository.** Scorecard publishes no private repository's results, and in one its job would need permissions to check out the code, so a private or internal project made from the template skips it.
- **It publishes its results to api.scorecard.dev**, for the README's badge, **and uploads them to code scanning**, as alerts of the Scorecard tool. The `main` ruleset's code scanning rule names CodeQL alone, so these alerts hold no pull request.
- **The workflow keeps to the rules under which api.scorecard.dev accepts results**, which [`.github/AGENTS.md`](../../.github/AGENTS.md) lists, and a run whose results it rejects fails (`fail_on_publish_error`).
- **Scorecard's job may ask for an OIDC token, and nothing more. A second job, which runs none of Scorecard's code, uploads the results to code scanning**: a token that can write there can also change any alert, such as dismiss one of CodeQL's that holds a merge. That job refuses results that name a tool other than Scorecard, which could stand in for that tool's analysis, and uploads them under a category of their own. Neither job restores or saves a cache (`cache-mode: none`). actionlint 1.7.12 does not know that key: [`.github/actionlint.yaml`](../../.github/actionlint.yaml) ignores that one finding, in that one file.
- **A Scorecard alert is fixed where the practice is worth it, or dismissed with the maintainer's agreement**, as `won't fix`, with the reason.

## Consequences

- The README shows the score, and anyone can read each check's result in Scorecard's viewer.
- Some checks may score low from the first run. Each is an alert in code scanning, to fix or to dismiss with its reason; none holds a merge.
- The action runs its image by tag, `ghcr.io/ossf/scorecard-action:v2.6.0`: Scorecard's release process names the tag in `action.yaml` because the image is built after that commit. So the commit pins the action, but not the code it runs, which gets its job's token, may ask for an OIDC token, and writes the results that the upload job sends to code scanning. A release's signature is still safe: its documented check accepts only `release.yml`, run on a version tag ([ADR 0057](0057-keep-the-signing-key-to-version-tags.md)). A cloud role that trusted every workflow of `main` would trust this job too: a project that adds one names the workflow that needs it.
- Dependabot proposes new commits of its actions, as for every workflow. A new release of the action may change the rules on publishing; a run that breaks them fails.
- A project made from the template publishes its own score once the workflow runs on its default branch. Its README's badge must name its own repository.
