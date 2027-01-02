//! How each check is made of a change, on this machine.

use std::{
    fs,
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    time::Duration,
};

use super::{
    Check, MAIN, Missing, Plan,
    change::Change,
    ci::PACKAGES,
    line::{Line, said},
    tool::{ACTIONLINT, AST_GREP, BETTERLEAKS, DENY, MACHETE, OASDIFF, Tool, ZIZMOR},
};
use crate::{
    affected::{self, git},
    integrations::{self, Found, INTEGRATIONS, Integration, SERVICES},
};

/// The check with CI's own command, if the change affects a package.
pub(super) fn as_ci_does(change: &Change, check: &Check) -> Option<Plan> {
    change.any()?;
    Some(Plan::Run(vec![Line::new(check.ci.first()?.split(' '))]))
}

/// As [`as_ci_does`], for a check that a project's CI may not make.
fn where_ci_does(change: &Change, check: &Check) -> Option<Plan> {
    let starts = check.ci.first()?.split(PACKAGES).next()?.trim_end();
    change.ci_runs(starts).then(|| as_ci_does(change, check))?
}

/// CI's `commands`, with `tool` as this machine has it: `None` only if CI runs
/// none of them.
fn with(change: &Change, tool: &Tool, commands: &[&str]) -> Option<Plan> {
    let Some(pinned) = change.ci.tool(tool.name) else {
        let runs = change.ci.commands().any(|it| commands.contains(&it));
        return runs.then(|| {
            Plan::Not(Missing::here(
                format!("no workflow says which {} it runs", tool.name),
                format!("name its version there, as in `tool: {}@1.2.3`", tool.name),
            ))
        });
    };
    let starts = match tool.find(change.root, &pinned) {
        Ok(starts) => starts,
        Err(missing) => return Some(Plan::Not(missing)),
    };
    let line = |command: &&str| {
        // The words that start it: an image's are one.
        let first = match command.starts_with("docker://") {
            true => 1,
            false => tool.starts.len(),
        };
        let args = command.split(' ').skip(first);
        Line::new(starts.iter().map(String::as_str).chain(args))
    };
    Some(Plan::Run(commands.iter().map(line).collect()))
}

/// The new migrations, against those of the base and the rules, and, where
/// everything is checked, every one against the rules.
pub(super) fn migrations(change: &Change, _: &Check) -> Option<Plan> {
    change.any()?;
    let mut lines = Vec::new();
    if change.all {
        lines.push(Line::new(["cargo", "xtask", "migrations", "--all"]));
    }
    if let Err(Missing { why, takes }) = &change.fork {
        let missing = Missing {
            why: format!("the new ones against those that are merged: {why}"),
            takes: takes.clone(),
        };
        return Some(Plan::Part(lines, missing));
    }
    lines.push(since_the_base(change, "migrations"));
    Some(Plan::Run(lines))
}

/// What `cargo xtask <command>` says of the change, compared with its base.
fn since_the_base(change: &Change, command: &str) -> Line {
    let base = change.base.filter(|base| *base != MAIN);
    let base = base.map(|base| ["--base", base]);
    Line::new(
        ["cargo", "xtask", command]
            .into_iter()
            .chain(base.into_iter().flatten()),
    )
}

pub(super) fn unused_dependencies(change: &Change, check: &Check) -> Option<Plan> {
    change.any()?;
    with(change, &MACHETE, check.ci)
}

pub(super) fn dependencies(change: &Change, check: &Check) -> Option<Plan> {
    change.any()?;
    with(change, &DENY, check.ci)
}

/// CI's image of actionlint has shellcheck too, which reads the scripts.
pub(super) fn workflow_lint(change: &Change, check: &Check) -> Option<Plan> {
    // `-color` is for GitHub's log.
    let plan =
        with(change, &ACTIONLINT, check.ci)?.each(|line| line.words.retain(|it| it != "-color"));
    let installed =
        matches!(&plan, Plan::Run(lines) if lines.iter().any(|it| it.words == ACTIONLINT.starts));
    if installed && said(change.root, &["shellcheck", "--version"]).is_none() {
        return Some(plan.without(Missing::here(
            "the scripts: shellcheck is not installed",
            "https://github.com/koalaman/shellcheck#installing",
        )));
    }
    Some(plan)
}

/// Some of zizmor's audits ask GitHub, with the token of whoever runs it,
/// which may reach more than CI's. It leaves them out.
pub(super) fn workflow_security(change: &Change, check: &Check) -> Option<Plan> {
    let offline = |line: &mut Line| {
        let path = line.words.len() - 1;
        line.words.insert(path, "--offline".to_owned());
    };
    let plan = with(change, &ZIZMOR, check.ci)?.each(offline);
    Some(plan.without(Missing::in_ci(
        "the audits that ask GitHub, which CI makes with a token of its own",
    )))
}

/// The rules' own tests, and then the code.
pub(super) fn code_patterns(change: &Change, check: &Check) -> Option<Plan> {
    with(change, &AST_GREP, check.ci.get(..2)?)
}

/// It reads commits, as CI does, and so nothing that is not one yet, or that
/// this clone lacks.
pub(super) fn secrets(change: &Change, check: &Check) -> Option<Plan> {
    let mut plan = with(change, &BETTERLEAKS, check.ci)?;
    if !change.uncommitted().is_empty() {
        plan = plan.without(Missing::here(
            "what is not committed yet",
            "commit it, and run this again before you push: what is pushed is public for good",
        ));
    }
    let shallow = git(change.root, &["rev-parse", "--is-shallow-repository"]);
    if shallow.is_ok_and(|it| it.trim() == "true") {
        plan = plan.without(Missing::here(
            "the commits that this shallow clone lacks",
            "git fetch --unshallow",
        ));
    }
    Some(plan)
}

/// Compares the description of the REST API with that of the commit where the
/// branch left its base. CI compares it with the base as it is then.
pub(super) fn rest_compatibility(change: &Change, check: &Check) -> Option<Plan> {
    let plan = with(change, &OASDIFF, check.ci)?;
    let fork = match &change.fork {
        Ok(fork) => fork,
        Err(missing) => return Some(Plan::Not(missing.clone())),
    };
    // Where the base has none, there is nothing to compare, in CI either.
    let before = git(
        change.root,
        &["show", &format!("{fork}:server/openapi.json")],
    )
    .ok()?;
    let written = fs::create_dir_all(&change.scratch)
        .and_then(|()| fs::write(change.scratch.join("base.json"), before));
    if let Err(err) = written {
        return Some(Plan::Not(Missing::here(
            format!("could not write to {}: {err}", change.scratch.display()),
            "a build folder that can be written to",
        )));
    }
    let root = change.root.display().to_string();
    Some(plan.each(|line| {
        for word in &mut line.words {
            *word = word.trim_matches('"').replace("$GITHUB_WORKSPACE", &root);
        }
        // As CI does: oasdiff takes settings from the folder that it runs in,
        // and some of them would hide what it finds.
        line.folder = Some(change.scratch.clone());
    }))
}

/// Compares the GraphQL schema with that of the commit where the branch left
/// its base, as CI does. A project adds this to its CI once a client relies
/// on GraphQL.
pub(super) fn graphql_compatibility(change: &Change, check: &Check) -> Option<Plan> {
    change.ci_runs(check.ci.first()?).then_some(())?;
    Some(match &change.fork {
        Ok(_) => Plan::Run(vec![since_the_base(change, "graphql-compatibility")]),
        Err(missing) => Plan::Not(missing.clone()),
    })
}

/// The tests, all of them, also once one has failed, and as they run in CI: a
/// snapshot that is missing fails there, and is written elsewhere.
///
/// A project's CI runs the ignored ones with them. Those of Bento's services
/// are [`integration_tests`]; what another needs is not known here.
pub(super) fn tests(change: &Change, check: &Check) -> Option<Plan> {
    let plan = as_ci_does(change, check)?.each(|line| {
        line.env.push(("CI", "true"));
        line.words.push("--no-fail-fast".to_owned());
    });
    let with_ignored = check.ci.get(1)?;
    if !change.ci.commands().any(|it| it == *with_ignored) {
        return Some(plan);
    }
    let packages = &change.affected.packages;
    let others = integrations::of_none(change.root, &change.packages, packages).unwrap_or_default();
    let Some((file, name)) = others.first() else {
        return Some(plan);
    };
    let more = match others.len() - 1 {
        0 => String::new(),
        more => format!(", and {more} more"),
    };
    let file = affected::printable(file);
    Some(plan.without(Missing::here(
        format!("the ignored tests of no service that Bento knows: {name} in {file}{more}"),
        format!(
            "start what they need, and {}",
            with_ignored.replace(PACKAGES, &change.packages_shown())
        ),
    )))
}

pub(super) fn names_of_other_tests(change: &Change, check: &Check) -> Option<Plan> {
    where_ci_does(change, check)
}

pub(super) fn doc_warnings(change: &Change, check: &Check) -> Option<Plan> {
    let warnings = ("RUSTDOCFLAGS", "-D warnings");
    Some(where_ci_does(change, check)?.each(|line| line.env.push(warnings)))
}

pub(super) fn proofs(change: &Change, check: &Check) -> Option<Plan> {
    let plan = where_ci_does(change, check)?;
    Some(if crate::prove::runs_here() {
        plan
    } else {
        Plan::Not(Missing::here(
            "Verus has no release for this machine",
            "Linux or macOS, on x86-64 or arm64",
        ))
    })
}

/// The tests that the change calls for, of each integration whose services
/// are here.
pub(super) fn integration_tests(change: &Change, check: &Check) -> Option<Plan> {
    let called: Vec<&Integration> = INTEGRATIONS
        .iter()
        .filter(|it| change.integrations.names.contains(it.name))
        .collect();
    let gone: Vec<Gone> = SERVICES
        .iter()
        .filter(|(_, found)| !is_here(*found))
        .map(|(service, found)| Gone::Service(service, *found))
        .chain((change.own && knows_no_release(change.root)).then_some(Gone::Release))
        .collect();
    let (here, stopped): (Vec<&Integration>, Vec<&Integration>) = called
        .into_iter()
        .partition(|it| !gone.iter().any(|gone| gone.stops(it)));

    let runs: Vec<(Vec<String>, Vec<String>)> = if here.is_empty() {
        Vec::new()
    } else if stopped.is_empty() {
        change.integrations.invocations()
    } else if change.integrations.everywhere {
        let filters = here.iter().map(|it| format!("{}::", it.name)).collect();
        vec![(vec!["--workspace".to_owned()], filters)]
    } else {
        let runs = change.integrations.runs.iter().cloned();
        runs.map(|mut run| {
            run.names
                .retain(|name| here.iter().any(|it| it.name == *name));
            (run.cargo_args(), run.filters())
        })
        .filter(|(_, filters)| !filters.is_empty())
        .collect()
    };
    let at: Vec<String> = SERVICES
        .iter()
        .filter(|(service, _)| here.iter().any(|it| it.services.contains(service)))
        .map(|(service, found)| match found {
            Found::Variable(name) => format!("{service} at {name}"),
            Found::Port(port) => format!("{service} at localhost:{port}"),
        })
        .collect();
    let line = |(packages, filters): &(Vec<String>, Vec<String>)| {
        let words = check.ci.first()?.split(' ').flat_map(|word| match word {
            PACKAGES => packages.iter().map(String::as_str).collect(),
            "--locked" => vec![word, "--no-fail-fast"],
            "\"${tests[@]}\"" => filters.iter().map(String::as_str).collect(),
            word => vec![word],
        });
        let mut line = Line::new(words);
        line.env.push(("CI", "true"));
        line.about = Some(format!("with {}", at.join(", ")));
        Some(line)
    };
    let lines: Vec<Line> = runs.iter().filter_map(line).collect();
    match (lines.is_empty(), stopped.is_empty()) {
        (true, true) => None,
        (false, true) => Some(Plan::Run(lines)),
        (true, false) => Some(Plan::Not(lacks(change.root, &stopped, &gone))),
        (false, false) => Some(Plan::Part(lines, lacks(change.root, &stopped, &gone))),
    }
}

/// What keeps the tests of an integration from running here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// A service that is not where they look for it.
    Service(&'static str, Found),
    /// The tags, which say what the last release is. Without one, the tests of
    /// an upgrade pass, and upgrade nothing.
    Release,
}

impl Gone {
    fn stops(self, integration: &Integration) -> bool {
        match self {
            Self::Service(service, _) => integration.services.contains(&service),
            Self::Release => integration.name == "upgrade",
        }
    }
}

/// What the tests that need `service` lack, if it is not here.
pub(super) fn lacks_service(root: &Path, service: &str) -> Option<Missing> {
    let (service, found) = SERVICES.iter().find(|(name, _)| *name == service)?;
    (!is_here(*found)).then(|| {
        let named = INTEGRATIONS.iter().filter(|it| it.services == [*service]);
        let named: Vec<&Integration> = named.take(1).collect();
        lacks(root, &named, &[Gone::Service(service, *found)])
    })
}

/// Whether a service is where tests look for it.
fn is_here(found: Found) -> bool {
    /// How long a service on this machine may take to answer.
    const SOON: Duration = Duration::from_millis(300);
    match found {
        Found::Variable(name) => std::env::var_os(name).is_some_and(|value| !value.is_empty()),
        Found::Port(port) => ("localhost", port)
            .to_socket_addrs()
            .is_ok_and(|mut places| places.any(|it| TcpStream::connect_timeout(&it, SOON).is_ok())),
    }
}

fn knows_no_release(root: &Path) -> bool {
    git(root, &["tag", "--list", "v*"]).is_ok_and(|tags| tags.trim().is_empty())
}

/// What the tests of `integrations` lack of `gone`, and how to get it.
fn lacks(root: &Path, integrations: &[&Integration], gone: &[Gone]) -> Missing {
    let mut whys = Vec::new();
    let mut services = Vec::new();
    let mut takes = Vec::new();
    for gone in gone {
        let stopped = integrations.iter().filter(|it| gone.stops(it));
        let stopped: Vec<&str> = stopped.map(|it| it.name).collect();
        let (Some((last, others)), (why, then)) = (stopped.split_last(), gone.says(root)) else {
            continue;
        };
        whys.push(match others {
            [] => format!("{last}: {why}"),
            _ => format!("{} and {last}: {why}", others.join(", ")),
        });
        if let Gone::Service(service, _) = gone {
            services.push(*service);
        }
        takes.extend(then);
    }
    if !services.is_empty() {
        let start = format!("docker compose up -d --wait {}", services.join(" "));
        takes.insert(0, start);
    }
    Missing::here(whys.join("; "), takes.join(", and "))
}

impl Gone {
    /// What is wrong, and what it takes besides starting the service.
    fn says(self, root: &Path) -> (String, Option<String>) {
        match self {
            Self::Service(service, Found::Variable(variable)) => {
                // docker-compose.yml names the database after the project.
                let name = crate::rename::name(root).unwrap_or_default();
                let url = format!("{service}://{name}:{name}@localhost:5432/{name}");
                (
                    format!("{variable} is not set"),
                    Some(format!("{variable}={url}")),
                )
            }
            Self::Service(_, Found::Port(port)) => {
                (format!("nothing answers at localhost:{port}"), None)
            }
            Self::Release => (
                "this clone has no release's tag".to_owned(),
                Some("git fetch --tags".to_owned()),
            ),
        }
    }
}

/// The journeys, where a run downloads nothing but images of services.
pub(super) fn journeys(change: &Change, check: &Check) -> Option<Plan> {
    let command = check.ci.first()?;
    if !change.affected.journeys || !change.ci_runs(command) {
        return None;
    }
    Some(if crate::journeys::runs_here() {
        Plan::Run(vec![Line::new(command.split(' '))])
    } else {
        Plan::Not(Missing::here(
            "Docker does not run here, or has no image of Hurl yet",
            format!("{command}, which downloads what it needs the first time"),
        ))
    })
}

/// The build with the oldest Rust that the root manifest allows, where rustup
/// has it.
pub(super) fn minimum_rust_version(change: &Change, check: &Check) -> Option<Plan> {
    if !change.affected.msrv || !change.ci_runs("cargo +") {
        return None;
    }
    change.any()?;
    let manifest = fs::read_to_string(change.root.join("Cargo.toml")).unwrap_or_default();
    let version = manifest
        .lines()
        .find_map(|line| line.trim().strip_prefix("rust-version = "))
        .map(|version| version.trim_matches('"'));
    let Some(version) = version else {
        return Some(Plan::Not(Missing::here(
            "the root Cargo.toml names no `rust-version`",
            "name it there, below [workspace.package]",
        )));
    };
    let has_it = ["rustup", "run", version, "cargo", "--version"];
    if said(change.root, &has_it).is_none() {
        return Some(Plan::Not(Missing::here(
            format!("rustup has no Rust {version}"),
            format!("rustup toolchain install {version} --profile minimal"),
        )));
    }
    // `cargo` here is the one that runs this command, which knows no `+`.
    let args = check.ci.first()?.split(' ').skip(2);
    let words = ["rustup", "run", version, "cargo"].into_iter().chain(args);
    Some(Plan::Run(vec![Line::new(words)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_root;

    #[test]
    fn what_the_tests_of_an_integration_lack_is_named_once() {
        let root = workspace_root();
        let lacking = |names: &[&str], gone: &[Gone]| {
            let named = INTEGRATIONS.iter().filter(|it| names.contains(&it.name));
            lacks(&root, &named.collect::<Vec<_>>(), gone)
        };
        let store = Gone::Service("s3mock", Found::Port(9090));
        let one = lacking(&["s3"], &[store]);
        assert_eq!(one.why, "s3: nothing answers at localhost:9090");
        assert_eq!(
            one.takes.as_deref(),
            Some("docker compose up -d --wait s3mock")
        );

        let name = crate::rename::name(&root).expect("the name of the program");
        let all = lacking(
            &["postgres", "redis", "binary", "upgrade"],
            &[
                Gone::Service("postgres", Found::Variable("DATABASE_URL")),
                // Nothing here needs it.
                store,
                Gone::Service("valkey", Found::Port(6379)),
                Gone::Release,
            ],
        );
        assert_eq!(
            all.why,
            "postgres, binary and upgrade: DATABASE_URL is not set; redis and upgrade: nothing \
             answers at localhost:6379; upgrade: this clone has no release's tag"
        );
        assert_eq!(
            all.takes,
            Some(format!(
                "docker compose up -d --wait postgres valkey, and \
                 DATABASE_URL=postgres://{name}:{name}@localhost:5432/{name}, and git fetch --tags"
            ))
        );
    }
}
