# 0070. Leave Harden-Runner out of the jobs that can ask for an OIDC token

- Status: accepted
- Date: 2026-12-13

## Context

[ADR 0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md) starts every CI job that has steps with Harden-Runner, but twelve, so that its agent, which runs as root through every step, part of it from code that cannot be read, can neither take what they hold nor change what they decide. It left the two Claude jobs out, which are given the Claude OAuth token, and kept the agent in Scorecard's job, as one of the steps that api.scorecard.dev accepts ([ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md)).

Scorecard's job holds `id-token: write`, to sign the results it publishes with the workflow's identity. With it, the runner holds the URL of GitHub's OIDC provider and a bearer token for it, as `ACTIONS_ID_TOKEN_REQUEST_URL` and `ACTIONS_ID_TOKEN_REQUEST_TOKEN`, and each request names the audience of the token it asks for ([GitHub's reference](https://docs.github.com/en/actions/reference/security/oidc)). A compromised agent, as root, could ask for a token in `scorecard.yml`'s name, for any audience, and publish a forged score with it. It could not sign an image that passes the documented check, which accepts only `release.yml` at a version tag ([run the image](../guides/run-the-image.md)). CodeRabbit's review of #166 rated this Minor. On 2026-12-13, the maintainer decided to leave the agent out of that job, as out of the Claude jobs.

The other jobs that hold `id-token: write` leave it out already: `release.yml`'s image job and the two Claude jobs.

## Decision

- **Scorecard's job leaves Harden-Runner out**, as its upload job does. 18 of the 31 jobs that have steps start with it, in 7 workflows, and thirteen leave it out. `scorecard.yml` is as it was before #166.
- **A job that can ask for an OIDC token, with `id-token: write`, leaves it out**, whatever else it does: a kind that ADR 0068 did not name.

## Consequences

- **What Scorecard's job connects to is on no record**, as before #166: its checkout, its action, which runs its image by tag ([ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md#consequences)), and the upload of its results as an artifact.
- **api.scorecard.dev accepts the job's results as it did before #166**, when the job had no Harden-Runner step: its rules allow that step, and ask for none.
- **A new job that needs `id-token: write`**, to sign something or to reach a cloud provider, starts without the agent.
