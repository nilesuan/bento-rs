# 0068. Record what each CI job connects to, with Harden-Runner

- Status: accepted
- Date: 2026-12-13
- Amended by [0070](0070-leave-harden-runner-out-of-the-jobs-that-can-ask-for-an-oidc-token.md): Scorecard's job leaves Harden-Runner out too, as does every job that can ask for an OIDC token
- Amended by [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md): so do the jobs of `fork.yml` that report how another job ended, under the name of a required check
- Amended by [0211](0211-run-codeql-from-a-workflow.md): so do the two jobs that upload CodeQL's results

## Context

Every CI job runs code that this repository did not write: actions, pinned by commit ([ADR 0030](0030-pin-scan-and-sign-the-image.md)); tools, checked against their hashes; the build scripts of every crate; images, pinned by digest. A pin fixes what runs, not what it does. The checks read code, workflows and history ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md), [ADR 0061](0061-scan-every-commit-for-secrets-with-betterleaks.md)), and none sees a job at run time: a compromised build script or action that sends the job's token, a secret or the code to another host passes them all, as long as no advisory names it. In March 2025, a compromised tj-actions/changed-files fetched a script from another host and printed the secrets of thousands of repositories' runs in their logs ([CVE-2025-30066](https://github.com/advisories/GHSA-mrrh-fwg8-r2c3)); Harden-Runner flagged that connection, as its README records.

[Harden-Runner](https://github.com/step-security/harden-runner), by StepSecurity, under the Apache 2.0 licence, is an action that installs StepSecurity's agent on the runner. The agent records each domain that the job resolves and each outbound connection it makes, with the process that made it. On 2026-12-13, its README at v2.24.0 said:

- Its Community tier is free for public repositories on GitHub-hosted runners, with no account or key. A private repository, or a self-hosted runner, needs the paid tier; on a self-hosted runner without it, the step does nothing.
- In `egress-policy: audit`, it reports and blocks nothing, except StepSecurity's global block list of domains and addresses tied to active supply chain attacks, which is "enforced even in `egress-policy: audit` mode".
- It does not run in a job that runs in a container, or on `ubuntu-slim` ([its limitations](https://github.com/step-security/harden-runner/blob/a0aec960f8e7f7f2a0335a089fb53d28a4bedeab/docs/limitations.md)).

v2.24.0, published on 2026-12-02, is commit `a0aec960f8e7f7f2a0335a089fb53d28a4bedeab`, signed. It installs [agent](https://github.com/step-security/agent) v0.18.2, under the Apache 2.0 licence, from that agent's GitHub release, and checks it against the SHA-256 that the action holds. On 2026-12-13, the release's file for amd64 had that SHA-256, `804116410d1a061f68de628c1554aeb5033aa1fb39d8458bc8c14bc4db9d75de`.

What it sends to StepSecurity, read in [the action's source](https://github.com/step-security/harden-runner/tree/a0aec960f8e7f7f2a0335a089fb53d28a4bedeab/src) and [the agent's](https://github.com/step-security/agent/tree/c6d4cb03d27d3c550d1a653632b6be0492c40f93), the commit of its tag v0.18.2:

- When the job starts, the repository, the run's id, the job's name and an id of its own, to `agent.api.stepsecurity.io`, which so learns the runner's address (`setup.ts`).
- Each domain that the job resolves, with its address and time, and each outbound connection, with its address, port, domain and time, and the name, SHA-256 and parent of the process that made it, to `prod.app-api.stepsecurity.io` (`apiclient.go`).
- Not the job's token. The action passes the token only to download the agent from GitHub (`install-agent.ts`), which serves that file without one as well: on 2026-12-13, `github.com` redirected to the file with no token and with an invalid one.
- Process arguments and the files that the job writes go to the agent's detection code when a setting from StepSecurity turns its custom rules on (`eventhandler.go`). That code is in `step-security/armour`, which is private, so whether it sends them anywhere cannot be read.

In audit mode, the telemetry cannot be turned off: `disable-telemetry` takes effect only in block mode (`action.yml`).

## Decision

- **Every job that has steps starts with Harden-Runner, in audit mode**, but twelve: 19 of the 31 jobs, in 8 workflows. The three jobs of `ci.yml` only call the other workflows, and have no steps of their own.

  ```yaml
      - uses: step-security/harden-runner@a0aec960f8e7f7f2a0335a089fb53d28a4bedeab # v2.24.0
        with:
          egress-policy: audit
  ```

  It is the first step, so that it sees every step after it. A new job starts with it too, as [`.github/AGENTS.md`](../../.github/AGENTS.md) says, unless it is of a kind left out below: it releases, uploads to code scanning, is given a secret, picks whether a check runs that is required or that a decision record plans to require, or scans the workflows or the history for secrets.
- **It reports and fails no check for what it finds.** Each job's summary links to StepSecurity's report of its run, at `app.stepsecurity.io`: the connections of each step, and, once a few runs have built a baseline for the job, the ones outside it. The post step prints the agent's log in the job's log.
- **No permission is added, and no other input is set**: no secure registry, which the free tier offers for JavaScript's package managers alone; no policy store, API key or OIDC token.
- **It is pinned by commit, as every action is**, and Dependabot proposes its new commits, as it does for the others. The pin fixes the agent too, through the SHA-256 that the action holds.
- **Twelve jobs leave it out, so that it can neither take what they hold nor change what they decide.** The agent runs as root through every step, part of it from code that cannot be read, and a setting of StepSecurity's sends the files that a job writes to that code.
  - The release's three jobs. The image job publishes the image and signs it, with the signing key or an OIDC token ([ADR 0057](0057-keep-the-signing-key-to-version-tags.md)), and `docker/login-action` writes its token to disk. It publishes on the word of the other two, which check the commit and where the signing key is kept; a private repository on GitHub Free keeps its key as a repository secret, which reaches the second.
  - The two that upload to code scanning, with a token that can also dismiss a CodeQL alert that holds a merge: `rescan.yml`'s Released image, which logs in with `docker/login-action` too, and Scorecard's upload job.
  - Workflow security and Secrets, so that what zizmor and Betterleaks scan, and what they report, depends on no code but theirs and the checkout's.
  - What changed, What the pull request changes and DAST scope, which pick whether required checks run. A required check that they skip counts as passed, so a compromised agent in the first two could have ten required checks skipped at once. DAST is not required yet, but [ADR 0065](0065-test-the-running-server-from-outside.md) makes DAST scope and DAST required once DAST has passed for four weeks, and DAST scope could then have DAST skipped. The Claude review's check of whether a head needs a review keeps it: no ruleset requires the review, and no decision record plans to.
  - The two Claude jobs, `claude.yml`'s and `claude-code-review.yml`'s review, which are given the Claude OAuth token, a credential for an account outside GitHub. `claude.yml` is the maintainer's own again; the review workflow's check of whether a head needs a review keeps it.

  There, a record would cost more than it gives:
  - `ci.yml`'s Docker image job builds the same Dockerfile, with Harden-Runner, on the commit that a release publishes, and a release needs it to have passed. It reads no layer cache there, as a release reads none, so that it runs every step of the build, `cargo install cargo-auditable` included; a pull request's build still reads it.
  - The image job's first step stays the check that its attempt ran both checks, so that a stale attempt runs no other code.
  - Scorecard's upload job stays as [ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md) made it: only GitHub's own actions hold its token.
  - The rescan's Advisories has it.
  - The three that pick whether required checks run build xtask, which the Migrations job builds again, with Harden-Runner, on `main` and whenever a package changes.

  Every other job trusts the agent with its own result, as it trusts its pinned actions: a compromised agent could change that result. The maintainer accepted this on 2026-12-13, for the record that the agent gives.
- **Block mode is left for later.** A job's allow list can be made from its baseline once that is stable, in a decision of its own.

## Consequences

- **What a job connects to is on record**, step by step, except in those twelve jobs, and a connection that a job never made before is flagged in StepSecurity's report. Nothing tells the maintainer of one: reading the reports is part of the [maintenance plan](../product/maintenance-plan.md)'s review of the supply chain. Alerts by email or Slack are in the paid tier.
- **The reports are about a public repository.** The README links to other public projects' reports on `app.stepsecurity.io`: treat this one's as public too, as its logs are. StepSecurity holds the record of every run, by the repository's name.
- **The agent's log, in the job's log, records the arguments of each process started with `sudo`.** No workflow here runs `sudo`. GitHub masks a secret it knows in the log, but keep secrets out of a `sudo` command's arguments.
- **Every job takes a few seconds more**, to download and start the agent. The agent changes the runner's DNS, and Docker's in `/etc/docker/daemon.json`, to send lookups through itself, and restarts Docker: it does so in the first step, before any job's own use of Docker.
- **A job goes on unrecorded if the agent cannot be installed.** When its download from GitHub fails, or the file does not match its SHA-256, the step logs an error but passes: the action catches the failure, then exits with status 0 (`setup.ts`). If StepSecurity's service cannot be reached, the job goes on without a report. A job with no report was not recorded, which is no evidence that it connected to nothing.
- **Each job runs on a GitHub-hosted Ubuntu runner, outside a container**, as Harden-Runner needs. A job moved to `ubuntu-slim`, into a container, or onto a self-hosted runner is not recorded, and the step says so in its log.
- **The Scorecard job may keep it**: it is one of the steps that api.scorecard.dev accepts ([ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md)).
- **A project made from the template** copies the step with each job that has it. A public repository on GitHub-hosted runners needs nothing else. A private one needs StepSecurity's paid tier, or leaves the step out.
