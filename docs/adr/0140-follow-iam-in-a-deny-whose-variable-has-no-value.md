# 0140. Follow IAM in a `Deny` whose variable has no value

- Status: accepted
- Date: 2026-12-25
- Amends [0009](0009-access-module.md)

## Context

A policy may use variables, such as `${principal:Id}`, the caller's id. A request may have no value for one: an anonymous caller has no id. [ADR 0009](0009-access-module.md) has evaluation follow IAM, and does not say what happens then. In the code, a statement that uses such a variable never applied, whatever its effect.

For an `Allow`, that is the safe side: whoever has no id gets nothing by it. For a `Deny`, it is the other side. This one is there to keep everyone from other people's orders, and callers who were not signed in got past it:

```json
{
  "Effect": "Deny",
  "Action": "orders:*",
  "Resource": "*",
  "Condition": { "StringNotEquals": { "orders:CustomerId": "${principal:Id}" } }
}
```

On 2026-12-25, a server had it beside an `Allow` of `orders:GetOrder`, in a policy attached to `authenticated` and `anonymous`. An order's customer could read it, another user got a 404, and a request without a token read it (#417).

IAM denies that request. [AWS's page](https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_policies_variables.html#policy-vars-no-value) has nearly this policy as its example: nothing equals a value that is not there, so `StringNotEquals` holds, and a resource with such a variable matches no resource.

Alternatives:

- **Leave it, and say so in the documents,** as #419 did. Bento took IAM's language because people and agents know it already. Whoever does writes this `Deny`, and nothing tells them that it does not stop everyone.
- **Follow IAM in an `Allow` too.** One with `StringNotEquals` or `NotResource`, attached to `anonymous`, would begin to allow anonymous callers what it names, on an upgrade, without a word.
- **Have a `Deny` whose variable has no value always apply.** One with `StringEquals`, such as one that keeps people from what is their own, would then stop anonymous callers from everything that it names, which IAM's does not.
- **Refuse such a policy when it is written.** It is right for each role whose callers all have an id, and nothing says then that it will be attached to `anonymous` later.

## Decision

In a `Deny`, a condition's value or a resource that uses a variable without a value matches nothing, and the rest of the statement is read as ever: `Condition::holds`, in [condition.rs](../../modules/access/domain/src/condition.rs), and `Statement::applies`, in [document.rs](../../modules/access/domain/src/document.rs). So the condition holds with `StringNotEquals` and not with `StringEquals`, and the statement covers every resource with `NotResource` and none with `Resource`. What stands beside the variable in a list still counts.

An `Allow` that uses such a variable still never applies, which is stricter than IAM.

## Consequences

- Whoever has no value for a variable may do no more than someone whose value nothing else has, unless a condition tests the variable's own key. A property test and the [fuzz target](../../modules/access/domain/fuzz/fuzz_targets/access_policy_evaluation.rs) of evaluation check that.
- **Breaking,** for a project with a `Deny` that uses a variable: it may now stop requests that it let past, those of anonymous callers above all, and those of signed-in ones, admins included, where the variable is a fact that some requests lack, such as `${orders:CustomerId}`. With `"Null": { "<the variable's key>": "false" }` in its `Condition`, a `Deny` stays as it was, unless the key has several values. None of Bento's own policies has a `Deny`.
- The rule is the same for every variable, such as `${request:SourceIp}` where the caller's address is not known, and for a key that has several values, which can give a variable none.
- NOT RUN: the same policies on AWS. Its page shows the `Deny` with `StringNotEquals`. That `NotResource` then leaves nothing out, and that a list's other values still count, is how we read the rest of it. A simulator that is not AWS's, `@cloud-copilot/iam-simulate` 0.1.173, went against that page on 2026-12-25: there, neither `Deny` applied.
