# 0003. Modules communicate through contracts and consumer-owned ports

- Status: superseded by [0014](0014-independent-modules.md): adapters between modules moved to the server, and no module depends on another
- Date: 2026-12-04

## Context

Modules need each other: orders must know whether a customer exists. If orders used users' domain or tables directly, the two would be welded together. Any change in users could break orders, and users could never become a separate service.

## Decision

- A module that serves others publishes a `contracts` crate: traits and plain data types, no domain types. Its application layer implements the traits.
- A module that consumes another defines the port it needs **in its own domain, in its own words** (`CustomerDirectory`, not `UserDirectory`).
- The consumer's `infrastructure` crate implements that port on top of the provider's contract (`UsersCustomerDirectory`). That adapter is the only crate allowed to depend on another module, and only on its `contracts`.
- `server` connects the implementation to the consumer.
- Calls are synchronous and in-process. Asynchronous integration events are a future decision.

## Consequences

- The coupling between two modules is one small adapter. Providers can change their internals freely, and consumers keep their own vocabulary.
- If a module is extracted into a service, only the adapters that call it change.
- There is some boilerplate per relationship: a contract trait, a port, an adapter, and wiring.
- No transactions span modules. A workflow that crosses modules needs explicit design (ordering, compensation, or events).
