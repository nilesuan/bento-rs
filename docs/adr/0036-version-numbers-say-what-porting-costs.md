# 0036. Number the template's releases by what taking them costs a project

- Status: accepted
- Date: 2026-12-06

## Context

The template's releases need numbers, and a number must say something. [Semantic Versioning](https://semver.org/) says it for a public API that other code depends on: a package manager reads the number and upgrades dependents by itself, so a breaking change must change the major version.

Nothing depends on this template that way. A project copies the code once, with `cargo xtask rename`, and from then on owns it. Later releases reach it only when someone ports their changes by hand, and the [changelog](../../CHANGELOG.md) says, for each fix, what a project must change to get it. The crates are not published (`publish = false`), so no resolver reads their versions, and a tool such as `cargo-semver-checks` would compare Rust APIs that nothing outside the workspace links against.

What someone with a project made from the template asks of a new release is different:
- Does it fix a vulnerability that my copy has too?
- How much work is it to take the rest, and can I skip it?

The number also travels further than the template. The workspace's `version` in `Cargo.toml` becomes the project's own: it is what telemetry reports as `service.version`, Sentry's release, and the version in the `User-Agent` of calls to identity and email providers. A project made from 0.3.2 would report 0.3.2 as its own version until someone changes it.

## Decision

- **A release is a tag `vMAJOR.MINOR.PATCH` on `main`**, with a dated section in the changelog and the same number in the workspace's `version`.
- **The number says what a project made from an earlier release must do to take it:**
  - **Patch** (0.1.1): fixes only, each saying what to change. A vulnerability's fix ships as a patch of the latest release, under "Security", so that watching patches is enough to stay safe. A patch adds no feature and changes no rule. It does not break the API's clients either, unless a vulnerability can only be fixed that way, such as by tightening a limit; then the fix is marked as breaking ([ADR 0037](0037-what-the-api-promises-its-clients.md)).
  - **Minor** (0.2.0): new modules, adapters, settings and capabilities, and rules that only add. A project's code keeps working as it is, and taking the additions is optional.
  - **Major** (2.0.0): a change to what a project's own code is built on: the rules in [AGENTS.md](../../AGENTS.md), the layers and crate layout, the kernel's types and ports (`Actor`, `AppError`, `Authorizer`, `FeatureFlags`, `Jobs`), the `platform` and `web` APIs that modules call, or how migrations are kept. Taking anything after it means reworking the project's modules.
- **Before 1.0.0**, a minor release may also carry changes that make a project rework its code; the changelog lists each under "Changed" and says what to rework. A patch never does.
- **1.0.0 follows the first project.** Once a project has been made from the template and has ported at least one release, the assumptions about who uses it and how ([ASM-07, ASM-08](../product/assumptions.md)) have been tested, and the layout is worth promising.
- **The maintainer chooses the number at release time**, by reading the changelog's Unreleased section: a release that only fixes is a patch, one that adds is a minor, and one that changes what a project's modules are built on is a major, or a minor before 1.0.0. No tool enforces it, since none can tell what a change costs a project.
- **What this does not promise:**
  - The API that a project serves its own clients: that is the project's promise, made under [ADR 0037](0037-what-the-api-promises-its-clients.md).
  - The project's own version. A project sets its own `version` when it starts ([new project](../guides/new-project.md)), and the template's number means nothing to it afterwards.

## Consequences

- A project can watch the template's patches for security fixes alone, and read minors and majors when it has time.
- The release step includes choosing the number from the changelog, which the [delivery plan](../product/delivery-plan.md#ready-and-done) lists.
- Each project resets its version once, as the new project guide says. One that forgets reports the template's number in its telemetry and to providers.
- Nothing checks the number mechanically. A wrong bump is a documentation error, fixed in the next release's notes.
