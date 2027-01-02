# Change the default policies

Policies that come with Bento let people do the usual things with what is theirs: read their profile, change their password, keep their files. Each one is a default. An admin overrides it while the server runs, for everyone, for a group or for one user, and no restart or upgrade undoes that.

This guide does so on a running server. [What they may do](../architecture.md#what-they-may-do) explains policies, roles and groups.

## What is allowed out of the box

| Who | May | Policy |
| --- | --- | --- |
| Every signed-in user, through the role `authenticated` | read their own profile | `UsersSelfService` |
| | change their own password | `IdentityUserSelfService` |
| | connect apps to their own account, where the server [lets apps in](let-people-connect-apps.md), and list and disconnect them | `IdentityConnectedApps` |
| | see their own roles, groups and policies | `AccessSelfService` |
| | upload, read, list and delete their own files | `FilesSelfService` |
| | place, read, list and cancel their own orders | `OrdersSelfService` |
| | ask which features are on for them | `FeaturesSelfService` |
| Every service account, through `service` | see itself, and list, create and revoke its own client secrets | `IdentitySelfService` |
| | ask which features are on | `FeaturesSelfService` |
| Every caller without a token, through `anonymous` | ask which features are on | `FeaturesSelfService` |
| | send to a webhook of a module's, with the signature that it asks for ([guide](take-webhooks-from-other-systems.md)); users and service accounts may too | `JobsReceiveWebhooks` |
| Users who are given `support` | read any user, any order, and who each feature is on for | `UsersReadOnlyAccess`, `OrdersReadOnlyAccess`, `FeaturesReadOnlyAccess` |
| Users who are given `admin` | everything | `AdministratorAccess` |

Everything else is refused until a policy allows it. The policies that come attached to no role, such as `FilesReadOnlyAccess`, are [listed with the others](../architecture.md#what-they-may-do).

- **Some things ask no policy:** signing up, signing in and out, confirming an address, and resetting a forgotten password. They find out who someone is, so there is nobody to ask about yet ([ADR 0033](../adr/0033-who-authorizes.md)). So a user who may not change their password can still reset it, with a link sent to their address.
- **What is not built has no default yet:** a second factor, and a new email address. When they come, what users do about their own joins `IdentityUserSelfService` ([ADR 0155](../adr/0155-let-users-change-their-own-password-by-a-default-policy.md)).
- **Behind an identity provider**, passwords and connected apps are the provider's: changing a password here, or listing apps, answers 404 `identity.provider_managed`, whatever the policies say. The rest of this guide holds.

## Before you start

You need two access tokens, from [Try the API](try-the-api.md): an admin's in `ADMIN_TOKEN`, and in `TOKEN` that of a user without a role, whose id is `USER_ID`.

```sh
API=http://localhost:8080/api/v1
```

The examples are about changing one's password. To see who may, try it with a wrong password, which changes nothing:

```sh
curl -s "$API/auth/change-password" -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"currentPassword": "a wrong guess", "newPassword": "correct horse battery staple"}'
# HTTP 422 {…,"code":"identity.wrong_password"}
```

A 422 `identity.wrong_password` says that they may, and a 403 `authorization.denied` that they may not. What you change applies from the user's next request, with the token they have.

## Take it from everyone

Detach the policy from the role that everyone holds:

```sh
curl -X DELETE "$API/roles/authenticated/policies/IdentityUserSelfService" -H "Authorization: Bearer $ADMIN_TOKEN"
```

Now the request above answers 403. A `PUT` to the same address attaches the policy again. From a shell on the server, `bento detach-policy authenticated IdentityUserSelfService` and `bento attach-policy authenticated IdentityUserSelfService` do the same, with no token.

## Give it to some

Once it is off for everyone, attach the policy to a group, and add the people who may:

```sh
curl -X PUT "$API/groups/staff" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{"description": "The people who work here."}'
curl -X PUT "$API/groups/staff/policies/IdentityUserSelfService" -H "Authorization: Bearer $ADMIN_TOKEN"
curl -X PUT "$API/groups/staff/members/$USER_ID" -H "Authorization: Bearer $ADMIN_TOKEN"
```

A policy goes on a role of your own the same way, with `/roles/{role}/policies/{policy}`, and on one user, with `/users/{id}/policies/{policy}`.

## Take it from some

Leave the default on for everyone, and deny it to a group, such as the accounts that several people share. A `Deny` wins over whatever else allows it, for an admin too:

```sh
curl -X PUT "$API/policies/KeepThePassword" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{
    "description": "Nobody changes the password of a shared account.",
    "document": {"Statement": {"Effect": "Deny", "Action": "identity:ChangePassword", "Resource": "*"}}}'
curl -X PUT "$API/groups/shared_accounts" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{"description": "Accounts that several people sign in to."}'
curl -X PUT "$API/groups/shared_accounts/policies/KeepThePassword" -H "Authorization: Bearer $ADMIN_TOKEN"
curl -X PUT "$API/groups/shared_accounts/members/$USER_ID" -H "Authorization: Bearer $ADMIN_TOKEN"
```

## Put your own in its place

Nobody edits a built-in policy: it follows the code, and a `PUT` answers 409 `access.built_in_policy`, also for one of a module that is off. Read its document with `GET /policies/{name}`, change a copy, and save that under a name of yours. This one allows the change only from the office's addresses:

```sh
curl -X PUT "$API/policies/ChangePasswordAtTheOffice" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{
    "description": "Users change their own password, from the office.",
    "document": {"Statement": {"Effect": "Allow", "Action": "identity:ChangePassword",
                               "Resource": "urn:bento::users:user/${principal:Id}",
                               "Condition": {"IpAddress": {"request:SourceIp": "203.0.113.0/24"}}}}}'
curl -X PUT "$API/roles/authenticated/policies/ChangePasswordAtTheOffice" -H "Authorization: Bearer $ADMIN_TOKEN"
curl -X DELETE "$API/roles/authenticated/policies/IdentityUserSelfService" -H "Authorization: Bearer $ADMIN_TOKEN"
```

Attach yours before you detach the built-in one, so that nobody goes without in between. Behind a proxy, the address is the caller's only once `APP_CLIENT_IP_HEADER` names the header that holds it.

## Allow what no default allows

Users may not delete their own account, since whoever steals a token could then delete it for good. If you want them to, allow it:

```sh
curl -X PUT "$API/policies/DeleteYourself" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{
    "description": "Users delete their own account.",
    "document": {"Statement": {"Effect": "Allow", "Action": "users:DeleteUser",
                               "Resource": "urn:bento::users:user/${principal:Id}"}}}'
curl -X PUT "$API/roles/authenticated/policies/DeleteYourself" -H "Authorization: Bearer $ADMIN_TOKEN"
```

## Let a customer decide for their own people

Bento has no tenants yet ([not included](../architecture.md#not-included-yet)): one set of roles and policies serves everyone. Until it does, a group for each customer is the nearest thing. Its policies apply to its members alone, and someone of theirs can decide which, from those that you name:

```sh
curl -X PUT "$API/groups/acme" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{"description": "The people of Acme."}'
curl -X PUT "$API/policies/AcmeLead" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{
    "description": "Decides whether the people of Acme change their own password.",
    "document": {"Statement": {"Effect": "Allow",
                               "Action": ["access:AttachGroupPolicy", "access:DetachGroupPolicy"],
                               "Resource": "urn:bento::access:group/acme",
                               "Condition": {"StringEquals": {"access:PolicyName": "KeepThePassword"}}}}}'
curl -X PUT "$API/users/$LEAD_ID/policies/AcmeLead" -H "Authorization: Bearer $ADMIN_TOKEN"
```

- **Keep the condition.** Without it, the lead could attach `AdministratorAccess` to their group, and so to themselves.
- **Add the members yourself.** Whoever adds someone to a group puts its policies on them, a `Deny` included.
- **You have the last word:** a `Deny` that you attach to `authenticated` wins over what any group allows.

## What an upgrade changes

A start, of the same release or of a later one, attaches a built-in policy to a role only as it creates either, and detaches none but those that a release retires. So where you attached or detached one, it stays that way. Three things to know:

- **A release may change what a built-in policy allows.** That reaches whoever holds it, through whatever you attached it to. Your own policies stay as you wrote them, so if one began as a copy, see whether the change belongs in it too.
- **A release may bring a new built-in policy**, and its first start attaches it to the roles that it is for, even where you had detached others. To hold one back from the beginning, detach it with the new release's `bento detach-policy`, after its `bento migrate` and before its first instance starts: that command installs the new policies itself.
- **[The changelog](../../CHANGELOG.md) names both.**

To have the same overrides in each deployment, run them with every release: attaching what is attached, or detaching what is not, changes nothing.

## See what applies

| To see | Ask |
| --- | --- |
| The policies of each role | `GET /roles` |
| What one user holds | `GET /users/{id}/roles`, `/groups` and `/policies` |
| What a policy allows | `GET /policies/{name}` |
| Who changed what a role holds, and when | `GET /access/changes?resource=urn:bento::access:role/authenticated` |

If admins lock themselves out, `bento attach-policy admin AdministratorAccess` or `bento detach-policy admin <policy>` lets them back in.

## Test it

End to end, as `admins_override_a_default_policy_for_everyone_or_a_group_and_a_restart_keeps_it` does in `server/tests/api/access.rs`. What a module of your own allows by default is in its `MODULE_ACCESS` ([its recipe](../../modules/AGENTS.md)).
