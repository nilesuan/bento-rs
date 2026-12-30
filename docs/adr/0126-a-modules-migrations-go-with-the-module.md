# 0126. A module's migrations go with the module

- Status: accepted
- Date: 2026-12-23
- Amends [0027](0027-merged-means-on-the-default-branch.md), and [0032](0032-retire-built-ins-by-name.md): a later release lists a removed module's built-in policies
- Amended by [0170](0170-turn-apis-and-modules-on-with-switches.md): `files` is turned off in `app.toml`, not removed, since `framework` depends on it; a project removes `orders` alone

## Context

[ADR 0027](0027-merged-means-on-the-default-branch.md) says that a merged migration never changes, and is never renamed or deleted. Yet the [guide to a new project](../guides/new-project.md#3-keep-or-drop-the-example-modules) has people delete `modules/orders`, and `modules/files` if nobody uploads anything, and their migrations go with them. So `cargo xtask migrations` refused the change that removed a module, and said to restore the files. `release.yml`, which compares each release with every earlier one, refused each release after it, in a project that had released with the module.

The rule is there for a server that starts on a database which ran the migration. sqlx compares the history in the database with the migrations in the binary, and refuses to go on when the binary lacks one. Each module keeps its history in its own schema ([ADR 0005](0005-postgres-schema-per-module.md)), and a server reads only the histories of the modules it holds. So the reason for the rule lasts as long as the module does.

Alternatives:

- **Keep a removed module's migrations.** No binary would hold them, so each project would keep files that nothing runs, and a folder under `modules/` that is no module.
- **List the removed modules in a file that the checks read.** It would say what the tree says already: the module's folder is gone.
- **Turn the check off for such a change**, with an option or a label. That would let an edit of another module's migration through with it.

## Decision

- **A module's migrations go with the whole module, and only then.** A change may delete them when it leaves nothing of `modules/<module>/`. While anything is left there, none of the module's merged migrations changes, is renamed or is deleted.
- **Both checks follow this.** `cargo xtask migrations`, on each push, compares a change with where it left the default branch. `release.yml`, on each release, compares the commit with every earlier release, in the modules that the commit holds.
- **The module's schema stays in each database until someone drops it by hand.** They drop it once no instance runs a release that has the module, and none will be rolled back to: until then, that release needs its tables. No migration drops it, since a module's migrations change only its own schema, and `cargo xtask migrations` still refuses one that names the schema of a module that the same change removes. The module's built-in policies stay as long, for the same reason: a start deletes those that the code lists as retired ([ADR 0032](0032-retire-built-ins-by-name.md)), so a later release lists them.
- **No other module takes the name while a database holds the schema.** `bento migrate`, and a server that migrates as it starts, would find a history there that their own module lacks, and stop. Once a release has held the module, its name is taken for good, since a database can come to a new release from any earlier one: `release.yml` refuses a release whose module of that name lacks one of the old one's migrations.
- **A module that is renamed is one that goes and another that comes.** A schema has its module's name, so the new module starts with an empty one, and with migrations of its own, which name it. Rename a module only while it holds nothing that anyone needs. After that, keep its name. Its data cannot move as a column's does when that is renamed, since neither module reads the other's tables, and writing to both is not one transaction. The name is also in the module's error codes, actions and resource names, which clients and admins' policies use ([guide](../guides/change-the-database-schema.md#common-changes)).

## Consequences

- A project removes `orders` or `files` as the guide says, and its checks pass. `cargo xtask migrations` names each module that a change removes, and says what is left to do in the databases.
- A module that is deleted by mistake no longer fails this check. The build fails instead, since the workspace and `server` name each module they hold.
- A module that comes back with the same files finds its history where it was. The check takes its migrations for new ones, so it refuses one that breaks a rule made since.
- Once a module is gone, deleting a user no longer erases what its schema holds of them ([ADR 0042](0042-erase-a-user-in-every-module.md)), and a rollback does not make up for that. So the drop should not wait longer than it must, and after a rollback that keeps the module, someone deletes those rows by hand. The drop takes the module's records of changes along ([ADR 0046](0046-refuse-edits-to-records-of-changes.md)): a project that must keep them exports them first.
