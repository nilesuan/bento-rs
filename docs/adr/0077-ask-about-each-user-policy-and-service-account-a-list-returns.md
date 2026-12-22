# 0077. Ask about each user, policy and service account a list returns

- Status: accepted
- Date: 2026-12-16
- Amends [0071](0071-ask-about-each-item-a-list-returns.md)

## Context

[ADR 0071](0071-ask-about-each-item-a-list-returns.md) has the orders, files and dead-jobs lists ask, once they have read their page, their list action and the item's read action about each item on it, and refuse the page when one ask is refused. It left the other lists asking as before, since their modules declare no condition key but access's two, which are for writes, and "asking `users:GetUser` about each user listed would be a change of its own".

Three of those lists return what a read of one item returns. `ListUsers` returns the `UserView` that `GetUser` returns, email included; `ListPolicies`, every policy's `PolicyView`, document included, as `GetPolicy` returns it; and `ListServiceAccounts`, the `ServiceAccountView` that `GetServiceAccount` returns. Each asked only its list action, `users:ListUsers`, `access:ListPolicies` or `identity:ListServiceAccounts`, on the list's resource. So a role allowed only the list action, or allowed both and denied the read action, got 404 or 403 for one item, and every item from the list (#193). The built-in policies are not affected: each that allows one of these list actions allows its read action too, on the same resources, and none denies.

[ADR 0018](0018-keyset-pagination.md) relies on "every list checks who may see what it returns", and the docs state ADR 0071's rule for every list. A read of these items asks with no facts: `users` and `identity` declare no condition key, and `GetPolicy` asks without access's two. So the asks about each item are the same request.

Options:

1. **Leave them.** A project that denies a read action must deny the list action too, and a list action goes on giving every item's read.
2. **Ask as ADR 0071's lists do.** The list action first, as before; once the page is read, the list action and the read action, on the list's resource, about each item, with `authorize_each`. An empty page needs only the list action.
3. **Ask both actions once, before reading.** One request in place of one for each item, but an empty page would need the read action too, and the rule the docs state for every list would need an exception.
4. **Ask on each item's own URN.** A `Deny` that names one user would reach the list, but the 403 would name that user, which ADR 0071 rules out.

The second was taken, as #193 proposed, since the Maintainer had asked for each such choice to take the proposed option.

## Decision

- **`ListUsers`, `ListPolicies` and `ListServiceAccounts` ask as ADR 0071's lists do.** First, their list action on the list's resource, as before. Then, once they have read the page, or every policy, and before they return anything, they ask with `authorize_each` about each item: the list action and the read action, `users:GetUser`, `access:GetPolicy` or `identity:GetServiceAccount`, on the same resource. One refusal refuses the page: 401 `authentication.required` for an anonymous caller, 403 `authorization.denied` for anyone else, or `FORBIDDEN` over GraphQL. The refusal names the action and the list's resource, never an item.
- **The asks carry no facts, and are made for each item all the same**, as the lists whose items have facts make them, so that a fact a module declares later goes where theirs go.
- **It amends ADR 0071**, whose last consequence no longer holds for these three lists. The lists that have no read action of their own ask as before: roles, groups, a principal's roles and groups, a group's members, client secrets, features, and the lists of changes.

## Consequences

- A role needs the read action wherever it has one of these list actions, as for ADR 0071's lists. Given `users:ListUsers` alone, or denied `users:GetUser`, it gets 403 for any page that holds a user, and when a user asks, the first page holds at least the caller. The policies list, which is not paged, always holds the built-in policies. Such a role still gets each page that holds no item, an empty list's or one past the last item, so the service-accounts list answers it only with empty pages.
- A `Deny` of one of these list actions needs no `Deny` of the read action beside it: the list refuses at its first ask, before it reads anything. A `Deny` of the read action on `*` would also refuse the read of oneself that `UsersSelfService` and `IdentitySelfService` allow.
- A `Deny` of the read action on the list's resource, or on `*`, reaches the list. One that names a single item's URN does not, as ADR 0071 decided. Nor does a read allowed on one item's URN alone count for the list, such as the read of oneself that `UsersSelfService` allows.
- It breaks clients and policies that worked before ([ADR 0037](0037-what-the-api-promises-its-clients.md)): a list asks for an action it did not need. It fails closed. Before 1.0.0, that goes in a minor release, under "Changed" ([ADR 0036](0036-version-numbers-say-what-porting-costs.md)).
- With `PolicyAuthorizer`, a page that holds items costs two reads of the caller's policies, where these lists read them once, and one decision for the first ask and two for each item: 201 for a page of 100 users, and 35 for the policies list, which is not paged, with the 17 built-in policies alone. ADR 0071 accepted the same for the orders list. Inferred, not measured.
- `access:ListUserPolicies` still returns the documents of a principal's policies without asking `access:GetPolicy`. `AccessSelfService` gives every user that list on themselves, to see what they hold, so asking the read action there is a decision of its own.
