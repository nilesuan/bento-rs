# Security policy

What bento-rs promises about security, and why each promise should hold, is in the [security assurance case](docs/product/assurance-case.md).

## Reporting a vulnerability

Please report a suspected vulnerability in bento-rs privately, through GitHub. On the repository's **Security** tab, choose **Report a vulnerability**, or open the [form](https://github.com/nilesuan/bento-rs/security/advisories/new) directly. Only the maintainer, and whoever they have work on the fix, coding agents included, can read your report.

Please don't open a public issue, discussion or pull request about it. If you cannot use GitHub's form, open an issue that asks for another way to send a report, and leave every detail of the problem out of it.

A useful report says:

- what is affected: the file, endpoint, setting or dependency, and the commit or release;
- how to reproduce it, as briefly as you can, against a copy that you run yourself;
- what an attacker could gain;
- whether it is already known in public.

Don't send passwords, tokens, personal data or anyone else's data. If your evidence holds some, say so in the report, and we will agree on how to share only what is needed.

## What this covers

| Product | Supported | Testing | Not covered |
|---|---|---|---|
| bento-rs, the code in this repository | `main`, and the latest release | This policy authorizes no testing of any system. Test a copy that you run yourself | Projects built on Bento, which belong to their own maintainers. The crates it depends on, whose maintainers or the [RustSec advisory database](https://rustsec.org/) take reports. The services it connects to, such as AWS, RabbitMQ, and mail and identity providers, which take reports through their vendors |

This project runs no service of its own. Its website is static pages, and this policy authorizes no testing of it either. Reporting here gives no one rights over anybody else's systems. If you are not sure whether something is covered, ask in a private report before you go further.

## Reporting safely

- Work against your own copy, with data you made.
- If you come across someone else's data, stop. Don't keep it or share it, and tell us in the report.
- Don't run load or denial-of-service tests, or anything that harms a service or its users.

Until the advisory is published, only those who work on it can see your report, and your contact details if you give them. What is written in its comments stays with them after that too.

## What to expect

bento-rs has one maintainer, and no response time is promised. You will hear back in the advisory's thread:

- whether the report is confirmed;
- what is planned;
- when a fix is ready.

If the problem lies in a dependency, or in a project built on Bento, you will be pointed to the people who can fix it. If we disagree about a finding, we talk it through in the same thread.

## Disclosure and credit

Your report stays private until its advisory is published. GitHub makes the advisory from the report, so its text is written anew before that, without your contact details or anything else that you ask us to leave out. The fix is public from the start:

1. **A confirmed vulnerability is fixed at once, in public:** in an ordinary pull request, where every check runs. The problem is public from then on, before a release holds the fix. That order suits a project that nobody is known to run yet. If you know of a server that runs bento-rs, please say so in your report.
2. **A release follows, with the fix in it.**
3. **The vulnerability is then published** as a [GitHub security advisory](https://github.com/nilesuan/bento-rs/security/advisories), which names the affected releases and the one that fixes it.

A project built on Bento receives no fix by itself, whether it takes Bento by a release's tag or holds a copy of it, so the advisory and the [changelog](CHANGELOG.md) also say what such a project must change. Nothing tells it either: Bento is not on crates.io, whose packages alone Dependabot and `cargo deny` look up. If you run one, watch [the releases](https://github.com/nilesuan/bento-rs/releases).

Please keep the details private until the fix is public, or until a date we agree on. The advisory credits you by name, unless you would rather it did not. There is no bug bounty.
