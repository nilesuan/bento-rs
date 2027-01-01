# 0029. Name resources with URNs

- Status: accepted
- Date: 2026-12-05
- Amends [0009](0009-access-module.md)
- Amended by [0117](0117-ship-bento-as-packages.md): every project's names start with `urn:bento:`, whatever the project is called, so a policy moves between projects as it is, and no longer says which one it is from
- Amended by [0221](0221-give-each-tenant-policies-of-its-own.md): the tenant's place in a name is filled for what is a tenant's

## Context

A policy names the resources it applies to, and a use case names the one it acts on. A name was `<module>:<type>/<id>`, such as `orders:order/0193…`. That is unique within one application, but not across the applications made from this template, which share module names. A name in a log, in an audit record, or in a policy copied from elsewhere did not say which application it meant. Nor did a name have a place for a tenant: if resources came to belong to tenants, the shape of every name would change.

AWS names its resources with ARNs, `arn:<partition>:<service>:<region>:<account>:<resource>`, and a policy may put wildcards in any part. URNs ([RFC 8141](https://www.rfc-editor.org/rfc/rfc8141)) are the standard shape for names that are not locations: `urn:<namespace>:<rest>`.

## Decision

- **A resource's name is a URN: `urn:<app>:<tenant>:<module>:<type>/<id>`**, such as `urn:bento::orders:order/0193…`.
  - `<app>` is the application's name, `kernel::APP`: the project's name, which `cargo xtask rename` sets.
  - `<tenant>` is empty. No resource belongs to a tenant yet. The slot is there so that tenants, if they come, change what goes in a name and not its shape: the parser, the checks, and policies that put `*` there stay as they are.
  - `<module>` and `<type>` are a module's prefix and one of the resource types its `MODULE_ACCESS` declares.
  - `<id>` is the resource's id or name, or `*` for every resource of the type, which listing and creating act on.
- **`kernel::urn(module, type, id)` builds every name**, inside each module's helpers in `authorization.rs` (`order(id)`). `kernel::urn!` builds the names known when the code is written (`ALL_ORDERS`), and a test checks that the two spell the app alike. Only tests and policy documents write a name out.
- **Policies match names as they did.**
  - `*` stands for any run of characters, `:` and `/` included, and `?` for one, in any part: `urn:bento::orders:*` is every resource of orders, `urn:bento::*` every resource of the application, and `urn:*:*:orders:order/*` every order.
  - Variables such as `${principal:Id}` work as before.
- **A policy is checked part by part when it is written.**
  - A resource that cannot match the name of a resource of a declared type is refused with a 422. The 422 says which part is wrong: another application, a tenant, a module that does not exist, a type the module lacks, or a missing id.
  - Parts with wildcards are checked as well: `urn:bento::orders:?rdr/*` matches no type.
  - Nothing after a `*` is checked, since the `*` may stand for anything, ids included.
- Actions and condition keys keep their form, `orders:CancelOrder` and `orders:CustomerId`, as in IAM: they name operations and facts, not resources.

## Consequences

- A name says which application it belongs to. Names from two applications never meet in logs or audit records, and a policy copied from another application is refused until its names are rewritten.
- Names are longer, by `urn:bento::`.
- Policies hold the application's name. Renaming a project after policies are stored means rewriting them. `cargo xtask rename` is meant as a new project's first step, before there are any.
- The names have the shape of a URN, but `bento`, and a project's name, is not a namespace registered with IANA. They are names private to the application, as ARNs are to AWS, and mean nothing elsewhere.
- Documents that name resources the old way no longer parse. A database holds such documents only if it ran an earlier version of this stack, and none of the stack is on `main` ([0027](0027-merged-means-on-the-default-branch.md)). On such a database, the server refuses to start, since it cannot read the built-in policies it would update. Dropping the `access` schema and migrating again resets it, and loses what admins made there: custom policies, roles and groups, members, and who holds what, `admin` included. Migrating restores the built-ins alone, with their default attachments, even those an admin had detached. The changelog says how to export it first and put it back, with `urn:bento::` in front of each resource but `*`, which keeps its meaning.
- No converter rewrites stored documents, and none is needed for a release: the stack reaches `main` together, so no released binary reads the old names, and none can be rolled back to. A binary from part way up the stack, run against a database that a later one converted, would read the URNs as names that match nothing: a custom `Deny` would stop applying. Run each development database with one binary, or reset it.
- A typo after a `*` is not caught: `urn:bento::*:ordr/*` is accepted, and matches nothing.
