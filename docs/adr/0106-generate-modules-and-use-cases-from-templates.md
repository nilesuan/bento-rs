# 0106. Generate modules and use cases from templates, with `cargo xtask`

- Status: accepted
- Date: 2026-12-23
- Amended by [0143](0143-start-a-project-from-a-clone.md): CI's step runs where the program has Bento's name, and no longer where GitHub marks the repository as a template
- Amended by [0200](0200-give-a-project-the-checks-as-a-package.md): the templates are built into the package `bento-checks`, so that the commands work in a project that has no `xtask/templates/`, and `new-module` writes a project's first module too

## Context

A new module is four crates, and some lines in each of the eight files that name every module. [The guide](../guides/add-a-module.md) had a person or an agent copy `modules/orders`, rename all that it holds, and take out what the new module had no use for: a feature, a port to the users module with its cache, and records of changes. #222 asks for commands that write a module and a use case, so that each starts correct and passes every check, and a review reads only what is its own.

Nothing compiles a generator's output until someone runs it. So it goes stale in two ways without a word: the code it writes stops compiling, or breaks a rule that came after it, and a file that it adds a line to no longer has the place where the line goes.

Alternatives:

- **Copy `orders` and rename it**, by command. There is one example to keep, and it always compiles. But `orders` shows patterns that most modules do not start with. The command would cut them out line by line, and would stop working in a project that has removed `orders`, as [each is told to](../guides/new-project.md#3-keep-or-drop-the-example-modules).
- **[cargo-generate](https://github.com/cargo-generate/cargo-generate)**, which starts a project from a template repository. Adding lines to the files that a project has already would be left to scripts of our own, in a language of its own (Rhai), and everyone who adds a module would install it.
- **Build the code from its syntax**, with `quote`. The code would have no comments, and nobody could read in the generator what it writes.
- **Templates, and a table of what each file gains.** Both read as the code that they become. Only a trial shows that they still fit.

## Decision

Two commands of xtask write the code from templates, and run the checks on it:

- **`cargo xtask new-module <module> [--entity <entity>]`** writes a module that keeps one kind of thing, such as invoices, each with an owner and a name. Its users create them and list their own, over REST and GraphQL, through a self-service policy, and what a deleted user owned is erased. It is kept in Postgres and in memory, under one contract, and tested end to end. The name is a placeholder: whoever runs the command puts what the module really keeps in its place. There is no contracts crate, as `orders` has none: a module gets one once another module needs it.
- **`cargo xtask new-use-case <module> <UseCase>`** writes a use case that acts on one of the things that a module keeps, found by its id. Its name is a verb and what it acts on, such as `GetInvoice`. It comes with its action, its REST route, its GraphQL field, its unit tests and its row in the table of refusals. `Get…` is whole. What another verb does, no command can know: the use case that it writes asks its authorizer, then fails with an internal error, and so its row in the table of refusals fails until someone writes the rest. Nobody takes it for done.

How they work:

- **A template is code as this repository writes it**, in [`xtask/templates/`](../../xtask/templates/), for a module called `warehouse` that keeps tiny widgets. Two words, since each way of writing them differs (`tiny_widget`, `TinyWidget`, `tiny-widget`), so the command puts the name in the place of the stand-in, written the same way. A template has no conditions and no loops.
- **An addition to a file goes where the file's own code says**, such as last in `Catalog::new([`. The command reads the file's tokens, so a comment misleads nothing, and no file needs a marker. A project's files change: when one has lost such a place, the command writes the rest, prints what is left to add and to which file, and fails.
- **What it cannot write, it refuses before it writes anything**, with the reason, such as a name that Rust, Postgres or GraphQL keeps for itself, or one that another module's type, GraphQL field, path or operation has already. It asks what the module keeps when its name does not say, as `boxes` does not. When a file then cannot be written, those written before it are taken back.
- **It ends as a person would**: it formats what it wrote, updates the snapshots, which builds the server, and checks the architecture. Then it says what comes next.

What keeps them from going stale:

- **`cargo test` runs each command on a copy of this workspace**, and checks what it wrote against the rules: every place is there, no stand-in is left, and neither the architecture check nor the migrations check finds anything. One test formats the copy before each use case, for a short name and for a long one, since `cargo fmt` breaks the lines that a long name makes too long. They compile nothing, so they take about six seconds. #222 proposed that a test compile the copy too. That takes minutes, and `cargo test` is run after each edit.
- **CI compiles it.** Tests without services ends by writing a module and three use cases, and runs on them what CI runs on every change: the tests, clippy, the format and the docs. It does so in the template's repository, when the change is to what they build on, `shared/` or `server/`, or to the commands or their templates. `cargo xtask affected --github` says so, as `generators`, which amends [ADR 0022](0022-check-what-a-change-affects.md).

## Consequences

- `cargo xtask new-module invoices`, then `cargo test --workspace`, passes with no edit, and so it does after `cargo xtask new-use-case invoices GetInvoice`. On 2026-12-23, so it did too in a project renamed to `my-api`, and in one without `orders`.
- **There are two examples to keep in step**: `orders`, which shows every pattern, and the templates, which show the least that a module needs. A change to how every module is written changes both, and one to how the server wires a module changes the tables in [`new_module.rs`](../../xtask/src/new_module.rs) too. The tests above fail until it does, and name the place that is gone.
- **A module without a feature, a job, a bridge or records of changes starts smaller.** One that needs them takes them from `orders` or `files`, as the guide says.
- **The step takes three to six minutes** of Tests without services, on the changes that run it. More than half of the six compile libraries again, as clippy, the docs and the server alone need them, where the job's cache does not hold them so, as on its first run.
- A project made from the template may change its templates, as its own way of writing a module changes. One that wants CI's step takes the condition on `is_template` off it. One that wants none of this deletes the three files of code, the templates and the step, as the [changelog](../../CHANGELOG.md) lists them.
