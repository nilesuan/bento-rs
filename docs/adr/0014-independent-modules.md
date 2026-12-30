# 0014. Keep modules independent: only the server connects them

- Status: accepted
- Date: 2026-12-04
- Supersedes [0003](0003-modules-communicate-through-contracts.md)
- Amended by [0025](0025-service-accounts.md): access's port is `KnownPrincipals`, which knows service accounts too, and the bridge that answers it `UsersAndServiceAccounts`
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): `framework` bridges the modules that come with Bento, in `framework/src/bridges/`, and `server` the project's, each in the file that plugs its module in

## Context

[ADR 0003](0003-modules-communicate-through-contracts.md) let a module's infrastructure crate depend on another module's `contracts` crate, so that it could answer its own port with them. `orders-infrastructure` and `access-infrastructure` depended on `users-contracts`, and `identity-infrastructure` on `users-contracts` and `notifications-contracts`. Each module kept its own vocabulary, but its build, its tests and its reuse came with the other module. Orders could not be compiled, tested or copied into another project without users, and removing a module meant editing the modules that used it.

What was wanted: every module stands alone, and no module depends on another.

Alternatives:

- **Keep ADR 0003.** Each edge is small, but it is still a compile-time dependency between modules, and every new relationship adds one.
- **Contracts in the kernel.** With `UserDirectory` in `shared/kernel`, every module would depend on the users module's vocabulary through the back door, and the kernel would grow with every module. The kernel keeps only what every module needs: errors, the caller, authorization, feature flags, time and paging.
- **A crate per pair of modules** (`bridges/orders-users`). Independent and explicit, but one more crate per relationship, which the server has to wire anyway.
- **Integration events.** Events would also decouple modules in time, but they are a larger change, and some needs are questions that want an answer now ("does this customer exist?"). They remain a future decision.

## Decision

- **A module never depends on another module.** No crate in `modules/<a>/` depends on a crate in `modules/<b>/`, as a dependency or as a dev-dependency. The architecture test enforces it, with a message that says how to fix it.
- **A module that needs something declares a port in its own domain, in its own words**, as before: orders' `CustomerDirectory`, access's `KnownUsers`, and identity's `UserAccounts` and `EmailOutbox`.
- **A module that offers something publishes it in its `contracts` crate**: traits and plain data types, implemented by its application layer. Only `server` uses them.
- **Bridges live in `server/src/bridges/`**, one file per module whose ports they answer: `orders::UsersCustomerDirectory`, `access::UsersKnownUsers`, `identity::UsersAccounts` and `identity::NotificationsEmailOutbox`. A bridge translates and delegates. It holds no rules and no wording, and it is tested in the server, against the module it calls, in memory.
- **What every module needs is a kernel port** instead, implemented by one module and handed to all of them by the server: `Authorizer` (access) and `FeatureFlags` (features).
- **Identity writes its own emails.** `EmailIdentityMailer`, in identity's infrastructure, writes them and posts them to identity's `EmailOutbox`, which a bridge hands to the notifications module. A new email changes identity only.

## Consequences

- Each module builds and tests alone, and can be copied into another project with only the shared crates. Its ports list what that project must provide.
- Removing a module means removing the bridges that call it, or answering its consumers' ports some other way, such as from another module or an external service. Nothing inside the other modules changes.
- A relationship costs a port, a contract, a bridge and the bridge's test. When the consumer's port or the provider's contract changes, the bridge changes with it, in the server.
- A port's contract checks (`infrastructure/tests/contract.rs`) run against the module's own adapters, such as orders' cached customer directory over a plain one. Bridges are tested in the server, against the real provider.
- Calls between modules stay synchronous and in process, and carry no actor. There is still no transaction across modules.
