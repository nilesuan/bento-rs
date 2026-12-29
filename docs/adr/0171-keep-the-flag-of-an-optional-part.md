# 0171. Keep the flag of an optional part, and have work that waits ask for its flag again

- Status: accepted
- Date: 2026-12-29
- Amends [0013](0013-feature-flags.md): a feature's declaration can say that its flag stays, and that it is on for everyone or for no one; and the port gets a question that fails when it cannot tell, for work that waits in a queue
- Amends [0164](0164-sweep-the-contents-that-no-file-record-names.md) and [0190](0190-count-the-whole-store-before-the-sweep-removes-anything.md): the declaration of `files:SweepUnusedContent` says both, so a rollout of it to some users is refused; and a page of the sweep that cannot tell whether it is on fails and is tried again, where it went on as if the feature were off
- Amends [0170](0170-turn-apis-and-modules-on-with-switches.md): a process that has a module off still runs its jobs, but leaves one that waits for a feature of the module, for a day, to a process that has the module on

## Context

[ADR 0170](0170-turn-apis-and-modules-on-with-switches.md) gives an API or a whole module a switch, which the server reads as it starts. On 2026-12-26 the maintainer also asked that the optional features inside a module be off until an admin turns them on, and turn on and off while the server runs ([#439](https://github.com/nilesuan/bento-rs/issues/439)). [Feature flags](0013-feature-flags.md) do that, but were made for behaviour that is being released. Three things did not fit:

- **A flag was there to be deleted.** Once a feature is on for everyone, its flag and its checks go. A part such as sending alerts to Slack is different: some projects never turn it on. Two features stay already, `identity:ConnectedApps` ([ADR 0165](0165-let-people-connect-apps-on-a-page-of-this-server.md)) and `files:SweepUnusedContent` ([ADR 0190](0190-count-the-whole-store-before-the-sweep-removes-anything.md)), but only a comment said so, and no admin sees that.
- **A rollout to some users leaves out the system.** So do 100 percent of them, since only `everyone` includes the system, service accounts and callers who are not signed in. What the server does by itself, as the sweep does, would look on in the list, and do nothing.
- **"Off" and "cannot be read" had one answer.** For a request that is right: its caller gets a 404, and can ask again. Work in a queue has no caller. A database that does not answer for a moment would have it dropped for good.

Which parts of a module get a flag was not written down either.

Not taken:

- **Work that does not ask again once it is queued.** An admin who turns alerts off, as when they go to a wrong address, would see those that wait go out all the same.
- **Work that waits until its feature is on again.** Hours or weeks later, old alerts would go out at once, and until then the queue grows.
- **A flag that cannot be read counting as on, for a job.** A failure would turn a feature on, which ADR 0013 rules out.
- **`is_on` failing where it cannot tell.** Each request would then decide what to do about it, and all of them want the same: off.
- **The system being in at 100 percent.** Whoever raises a share of users step by step would, with the last one, also turn on what the server does by itself.
- **Only warning of a rollout to some users**, for a feature that it cannot turn on. The admin who sets it may never see the log.

## Decision

### Which part of a module gets a flag

- **An optional part gets one.** The module works without it, and it sends something to another service, opens another way in, or is new and released bit by bit. Like every feature, it is off until an admin turns it on.
- **A basic gets none**: what the module cannot do without, or what keeps accounts and data safe. That is signing up, in and out, confirming an address, changing and resetting a password, a second factor, service accounts, roles and policies, erasing a user, and the records of changes. A flag that cannot be read counts as off, and that must lock nobody out and leave nobody less safe.
- **To keep a basic from some people**, take away the policy that allows it ([guide](../guides/change-the-default-policies.md)). A flag says whether something is released, and never who may use it.

### What a declaration can say

```rust
pub const SLACK: Feature = Feature::new("notifications:Slack", "Send alerts to Slack.")
    .lasting()
    .all_or_nothing();
```

- **`lasting()`: its flag stays**, for as long as the part does, since some projects never want that part, or since an admin must be able to stop it at once. Without it, a feature is temporary, as ADR 0013 has it, and goes with its checks once it is on for everyone. Such is `orders:Reorder`.
- **`all_or_nothing()`: it is on for everyone or for no one**, since the server itself does the work. Setting a share of users or named ones is refused with `features.all_or_nothing` (422), beside `everyone` too, where they would count for nothing, and nothing changes. That holds over REST, over GraphQL and for `bento set-rollout`.
- **A rollout to some users that is stored already**, from before a declaration said this, counts as off, and the list shows the feature off. Where it includes everyone, it stays on.
- **The list of features shows both**, as `lasting` and `allOrNothing`.
- `identity:ConnectedApps` is lasting: people who are signed in let apps in, so a share of them can have it. `files:SweepUnusedContent` is both.

### Work that waits in a queue

It asks for its feature twice, when it is queued and when its turn comes:

| The feature | When the work is queued: `may_be_on` | When its turn comes: `still_on` |
| --- | --- | --- |
| Is on | It is queued | It is done |
| Is off | It is not, and the rest of the request goes on | It is dropped: the job ends well, and the log says so. Turning the feature on again does not bring it back |
| Cannot be read | It is queued, with a warning in the log | The job fails as for any other fault, and is tried again. After its last try it waits among the dead jobs, for an admin |

- **Both ask for the same actor**: the system, for a feature that is all or nothing, or else the person whom the work is for, whose id the job carries. A rollout to some users never includes the system.
- **The port gets `check`**, which answers as `is_on` does and fails when it cannot tell. `may_be_on` and `still_on` are built on it, and come with the port. A request goes on asking `is_on` or `require`, for which a flag that cannot be read is off.
- **Each page of the sweep asks `check`**: one that cannot tell is tried again, from where it began. It asks for itself, each day anew, and has nothing to leave to others: where `files` is off, a page counts, and removes nothing, as while the feature is off.
- **A process that has the whole module off starts nothing for its features, and drops none of their work.** It still runs the jobs of a module that ran before ([ADR 0170](0170-turn-apis-and-modules-on-with-switches.md)), and each feature of the module is off there, whatever its rollout says. But another process may have the module on: servers that restart one after another, to turn it on again, take jobs from one queue. So there `still_on` fails with `feature.module_off`, and the worker leaves the job as it does one whose kind it does not know ([ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)): untried, to the others, for a day from when one of them first left it. After that it is a dead job, which an admin can retry once the module is on.

## Consequences

- **No migration, and nothing changes for users.** Admins see two more fields for each feature, and one more error code. A rollout of `files:SweepUnusedContent` to some users is now refused, where it did nothing.
- **Breaking for a project that implements `kernel::FeatureFlags` itself**, as over a flag service: it writes `check` too. Breaking changes are allowed before 1.0.0.
- **A feature stops at once only what asks.** A job that has asked goes on to its end. Long work asks at each step, as the sweep does at each page.
- **Turned off and on again before a job's turn comes, a feature leaves the job to be done.** Only a job whose turn comes while it is off is dropped.
- **Turned off everywhere with work waiting for its features, a module leaves dead jobs a day later**, each with an error in the log. To have that work dropped instead, turn the features off first, and the module once none of it waits.
- **While the rollouts cannot be read, each piece of work costs a job**, even where its feature is off: the job finds that out, and ends. While they stay unreadable, jobs die after their last try, and wait for an admin for `JOBS_DEAD_RETENTION_DAYS`. By default the queue is in the same database as the rollouts, so where one does not answer, neither does the other.
- **`features.checks` counts answers alone.** So it counts a request that asks for a flag that cannot be read, whose answer is off, and not a job that does, which gets none.
- A lasting feature's name is as final as any other's: never declare one again for something else once its part is gone.
- Slack, PagerDuty and webhooks of one's own (#239), SMS (#66), and settings that an admin changes while the server runs (#446) build on this.
