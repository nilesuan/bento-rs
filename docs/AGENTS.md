# The docs

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. People and agents read the same docs: neither has a copy of its own.

- **Decision records** ([adr/](adr/README.md)) hold one decision each, numbered in order.
  - Never rewrite an accepted one, nor add to it: any that is on `main`, released or not ([ADR 0187](adr/0187-leave-a-record-as-it-is-once-it-is-on-main.md)). Write a new one, and mark the old one `superseded by NNNN`, or `amended by NNNN` when the new one changes only part of it. Only its links are repaired in place.
  - Add each new one to the index.
- **Guides** are worked examples, checked against the code. When the code they show changes, change them in the same pull request, and run what they show.
- **The product's documents** ([product/register.md](product/register.md)) hold the release's scope, risks, known issues and evidence:
  - An ID (FR, NFR, ASM, RISK, DEP, KI, DEBT) is never reused or renumbered. Read the whole table before you take the next one, and check the open pull requests: two in flight can take the same number.
  - Evidence names the commit, the CI run and the date. What did not run says NOT RUN, and a number nobody measured says Not measured. Never present a plan as a result.
  - Name roles, such as Maintainer, never people.
- **Bento is a framework**, and what people make with it is a project built on Bento, which `cargo bento new` makes, or which starts as a copy of this repository. Write Bento with a capital: `cargo xtask rename` puts a project's name wherever `bento` stands, and leaves the framework's. Decision records, and the changelog's released entries, keep the words of their day, and some call Bento a template.
- **Words mean what the [glossary](glossary.md) says.** A change that brings a new word, gives one another meaning, or builds what the glossary calls planned, changes it there too. Write *system admin* or *tenant admin* where a reader could take one for the other.
- **Dates are absolute, and in UTC** (2026-12-05, from `date -u +%F`), as everywhere ([the root's AGENTS.md](../AGENTS.md#definition-of-done)): never "last week" or the writer's local date. A time names its zone, as in 07:16Z.
- **Links are relative, and must resolve**, anchors included: `cargo xtask architecture`, which `cargo test` runs, names each one that does not ([ADR 0089](adr/0089-check-that-markdown-links-resolve.md)).
- **Pictures** are in `assets/`. Each has an `alt` text that says what it shows, or an empty one if it only decorates. One with a background comes twice, `-light` and `-dark`, in a `<picture>`. GitHub runs no script in an SVG and loads no font for it, so draw its text as outlines. No check looks for a picture that is missing: open the page after you move one.
- **CHANGELOG.md** gets an entry under Unreleased for each notable change. A fix says what a project built on Bento must change to get it.
