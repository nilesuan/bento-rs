# 0001. Ship a modular monolith

- Status: accepted
- Date: 2026-12-04
- Amended by [0014](0014-independent-modules.md): modules never depend on each other; the server bridges them
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): two crates are composition roots, `framework` for the modules that come with Bento and `server` for the project's

## Context

This repository is the starting point for future API projects. Most of them start with one team and an unclear domain. Microservices pay off once boundaries are known and teams need to deploy independently. Before that, they mostly add network calls, distributed failures, more infrastructure and slower development. A plain monolith is cheap at first but tends to grow into a tangle that can never be split.

## Decision

Build a **modular monolith**: one binary (`bento`), one deployment, one database server, made of modules whose boundaries are as strict as service boundaries:

- each module is a set of crates under `modules/<name>/`;
- each module owns its data in its own Postgres schema ([0005](0005-postgres-schema-per-module.md));
- modules only talk through published contracts ([0003](0003-modules-communicate-through-contracts.md));
- `server` is the single composition root that assembles them.

## Consequences

- One thing to build, deploy, observe and debug. Calls between modules are in-process.
- Boundaries are enforced in code, so the codebase can grow without tangling.
- A module can be extracted into a service later: replace its contract implementation with a network client, move its schema. Consumers don't change.
- Modules share a process, so one module's resource-hungry code can affect the others, and the binary scales as a whole.
- Every module must follow the boundary rules from the start, which costs some ceremony on day one.
