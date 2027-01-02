# 0071. Ask about each item a list returns, and refuse the page when one is refused

- Status: accepted
- Date: 2026-12-15
- Amends [0019](0019-background-jobs.md)
- Amended by [0077](0077-ask-about-each-user-policy-and-service-account-a-list-returns.md): the users, policies and service-accounts lists ask about each item too, for `users:GetUser`, `access:GetPolicy` and `identity:GetServiceAccount` as well as their list actions, on the list's resource
- Amended by [0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md): `authorize_each` asks `Authorizer::first_denied`, which `PolicyAuthorizer` answers with its one read of the caller's policies, and records what it refuses, as every denial is recorded
- Amended by [0234](0234-read-the-callers-policies-once-for-a-list.md): a list asks with `authorize_first`, which gives what asks about its items, so that the caller's policies are read once for both

## Context

The orders, files and dead-jobs lists asked only their list action, with the customer, owner or kind they filter by: `orders:ListOrders` with `orders:CustomerId`, `files:ListFiles` with `files:OwnerId`, `jobs:ListDeadJobs` with `jobs:Kind`. Reading one item asks with all its facts (`on_order`, `on_file`, `on_dead_job`), and returns what the lists return: the order, the file's record, the dead job's payload and error. A condition on a fact that a request lacks is false, unless it is written to hold then: with `IfExists`, `ForAllValues:`, `Null` set to `true`, or a negated operator without `ForAnyValue:`.

So the lists showed what a read refused. With a `Deny` of `orders:GetOrder` and `orders:ListOrders` on `orders:TotalCents` over 100000, support got 404 for an order of 250000 cents, and found it whole in the customer's list; the same held for a `Deny` on `files:ContentType`. A role allowed `jobs:ListDeadJobs` but not `jobs:GetDeadJob`, which is "reading one dead job: its payload and why it died", read every payload from the list. The security review of #132 found it, and #148 records it. The built-in policies are not affected: none denies, the only facts they test are those the lists carry, and each one that allows a list action allows its read action too, on the same resources.

[ADR 0018](0018-keyset-pagination.md) relies on "every list checks who may see what it returns", and [ADR 0009](0009-access-module.md) lets admins restrict access "down to one resource or condition".

Options:

- **Document it.** A `Deny` on an item's fact would need `…IfExists`, which refuses every list, and the lists would still show what a read hides.
- **Leave the refused items out of the page.** Keyset pages make it hard: a page of refused items has no cursor to go on from, a refused item's cursor gives away its time and id, and filling a page means reading on without a bound.
- **Leave payloads and errors out of the dead-jobs list.** Removing a field breaks clients ([ADR 0037](0037-what-the-api-promises-its-clients.md)), and it fixes only the jobs.
- **Refuse the page.** Once the page is read, ask again about each item, with its facts, and refuse the whole page if one ask is refused, as the dead-jobs list already did for each kind on a page of every kind ([ADR 0019](0019-background-jobs.md)), and as the one list of changes does for each module's own list ([ADR 0047](0047-one-list-of-every-modules-changes.md)).

On 2026-12-15 the Maintainer asked for #148's recommended answers: refuse the page, and ask the read action too.

## Decision

- **A list asks twice.** Before it reads, it asks its list action on the list's resource, with the facts it filters by, as before. Once it has read the page, and before it returns anything, it asks about each item on the page: the list action and the item's read action, on the same resource, with the item's facts. Orders ask with `on_listed_order(action, &order)`, files with `on_listed_file(action, &file)`, and dead jobs with each kind on the page, whether or not `?kind=` names one. One refusal refuses the page, as `authorize` refuses a request: `authentication.required` (401) for an anonymous caller, `authorization.denied` (403) for anyone else.
- **The read action too**, since a list returns what a read returns. A `Deny` of `orders:GetOrder`, `files:GetFile` or `jobs:GetDeadJob` alone reaches the lists.
- **The asks name the list's resource**, such as `urn:bento::orders:order/*`, never the item's. A refusal names the resource asked about, so an ask on an item's URN would put its id in the 403. A policy that names one item's URN does not reach the lists.
- **`Authorizer::authorize_each(actor, &requests)`** asks about many requests, and fails as `authorize` does, for the first one refused. Its default asks about each in turn, so `FakeAuthorizer::asked()` lists every one. `PolicyAuthorizer` reads the caller's policies once for them all, and decides each as it decides one: a page of 100 orders costs two reads of the caller's policies, not 201.
- A page is loaded before these asks because policies test its items' facts, as [ADR 0033](0033-who-authorizes.md) allows, and nothing from it is returned until the authorizer answers.
- It amends [ADR 0019](0019-background-jobs.md): a page of dead jobs is asked about with each kind it holds whether or not `?kind=` names one, for `jobs:GetDeadJob` as well as `jobs:ListDeadJobs`.

## Consequences

- A policy that hides an item from a read hides it from the lists: a page that holds the item is refused whole.
- A caller refused one item cannot page past it. Only the dead-jobs list narrows, with `?kind=`. A refusal tells the caller that the page holds an item refused to them, and with `limit=1` which position it holds, but never its id.
- A list needs the read action as well as its own. A role given only a list action gets 403 for any page that holds an item. Every built-in policy that allows a list action allows the read action too. A role is given the read action under its list action's conditions, and denied it wherever the list action is denied: otherwise it reads by id what the list would not show, such as every module's dead jobs for a team whose list a condition on `jobs:Kind` keeps to its own.
- For files, the read action, `files:GetFile`, also downloads the content, and no action reads a record without it. So the right to list an owner's files now comes with the right to download them, and a role that should see files' records but not their content cannot list them.
- The first ask carries only the facts the list filters by. An `Allow` of a list action that tests another fact, such as `orders:Status`, needs `…IfExists` to let that ask through; the asks about each item then test the fact.
- It breaks clients and policies that worked before ([ADR 0037](0037-what-the-api-promises-its-clients.md)): a list asks for an action it did not need, and a project's policies on items' facts now refuse pages. Both fail closed.
- The kernel's port gains a method with a default, so an `Authorizer` that a project wrote keeps compiling, and asks about each request in turn. Before 1.0.0 that goes in a minor release, under "Changed" ([ADR 0036](0036-version-numbers-say-what-porting-costs.md)).
- A new list of items that have facts, or a read action, asks the same way: first with the facts it filters by, then `authorize_each` about each item on its page. The other lists ask as before: their modules declare no condition key but access's two, which are for writes, and asking `users:GetUser` about each user listed would be a change of its own.
