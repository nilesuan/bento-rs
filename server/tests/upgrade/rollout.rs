//! The steps of an upgrade, of the way back and of the way forward again,
//! each while people go on asking.

use std::{mem, thread, time::Duration};

use crate::{
    deployment::Deployment,
    people::{ASKED, Crowd, Person, each},
    releases::Release,
    requests::{Desk, Failed, Request},
    settings::Settings,
};

/// Once something has gone wrong, how long people go on, so that the account
/// says what else does.
const AFTERMATH: Duration = Duration::from_secs(2);

/// What a job that died has to do with: the one email that is refused, as
/// [`Settings`] has it.
const ONE_DEAD_JOB: &str = "SELECT count(*) FROM jobs.dead_jobs";

/// Goes from `last` to `new`, back and forward again, on a new database that
/// `test` names, and runs `breaks` once the migrations have run. How it went,
/// or what went wrong first: in which step, by which release, and in which
/// request.
pub fn roll_out(
    test: &str,
    last: &Release,
    new: &Release,
    breaks: Option<&str>,
) -> Result<String, String> {
    let mut rollout = Rollout::begin(test, last)?;
    let old_name = &*last.name;
    let new_name = &*new.name;

    rollout.step(&format!("{old_name} alone"), true, |_, _| Ok(()))?;
    let migrates = format!("{old_name} alone, while {new_name} migrates");
    rollout.step(&migrates, false, |deployment, _| migrate(deployment, new))?;
    let ahead = format!("{old_name} alone, on the tables of {new_name}");
    rollout.step(&ahead, true, |deployment, _| {
        breaks.into_iter().for_each(|sql| deployment.sql(sql));
        Ok(())
    })?;
    for (way, from, to) in [("", last, new), ("back: ", new, last), ("again: ", last, new)] {
        let beside = format!("{way}{} beside {}", to.name, from.name);
        rollout.step(&beside, true, |deployment, admin| {
            deployment.serve(to)?;
            hand_over(deployment, admin, from, to)
        })?;
        let alone = format!("{way}{} alone", to.name);
        rollout.step(&alone, true, |deployment, _| deployment.stop(from, "serve"))?;
    }
    rollout.end(new)
}

/// What the deployment's operator runs before any server of `new`.
fn migrate(deployment: &mut Deployment, new: &Release) -> Result<(), String> {
    deployment.run(new, &["migrations"])?;
    deployment.run(new, &["migrate"])?;
    let listed = deployment.run(new, &["migrations"])?;
    match listed.lines().find(|line| line.contains("pending")) {
        Some(pending) => Err(format!("`migrate` left this: {pending}")),
        None => Ok(()),
    }
}

/// The workers of `from` stop, its servers leave some jobs, and the workers
/// of `to` do them.
fn hand_over(
    deployment: &mut Deployment,
    admin: &Person,
    from: &Release,
    to: &Release,
) -> Result<(), String> {
    deployment.stop(from, "work")?;
    let leaves = deployment.server(from);
    let desk = deployment.desk.at(&leaves);
    let left = Errands::leave(&desk, deployment, admin);
    let left = left.map_err(|_| format!("what {} leaves to do", from.name))?;
    deployment.work(to)?;
    let what = format!("{} does the jobs that {} left", to.name, from.name);
    deployment.wait_until(&what, || left.done(deployment))
}

/// What one release leaves for the workers of the other.
struct Errands {
    /// Somebody who waits for two emails, and has deleted a file.
    waits: Person,
    /// The files whose content has to go.
    contents: Vec<String>,
    /// Somebody whom an admin has deleted, and all of whose data has to go.
    gone: Person,
}

impl Errands {
    fn leave(desk: &Desk, deployment: &Deployment, admin: &Person) -> Result<Self, Failed> {
        let mail = &*deployment.mail;
        let name = format!("after-{}", uuid::Uuid::now_v7().simple());
        let mut waits = Person::sign_up(desk, &format!("waits-{name}"))?;
        waits.upload(desk, mail)?;
        let mut contents: Vec<_> = waits.files.keys().cloned().collect();
        waits.delete_file(desk)?;
        waits.reset_password(desk, mail)?;
        let mut gone = Person::sign_up(desk, &format!("goes-{name}"))?;
        gone.order(desk, mail)?;
        gone.upload(desk, mail)?;
        contents.extend(gone.files.keys().cloned());
        desk.ask(&Request::delete(&format!("/users/{}", gone.id), &admin.token), 204)?;
        gone.is_out(desk)?;
        Ok(Self { waits, contents, gone })
    }

    fn done(&self, deployment: &Deployment) -> bool {
        let kept = deployment.contents();
        let orders = format!(
            "SELECT count(*) FROM orders.orders WHERE customer_id = '{}'",
            self.gone.id
        );
        self.waits.got_every_email(&deployment.mail).is_ok()
            && !self.contents.iter().any(|content| kept.contains(content))
            && deployment.count(&orders) == 0
    }
}

struct Rollout {
    deployment: Deployment,
    settings: Settings,
    people: Vec<Person>,
}

impl Rollout {
    /// `last` runs, and has been set up.
    fn begin(test: &str, last: &Release) -> Result<Self, String> {
        let mut deployment = Deployment::new(test);
        deployment.desk.journal.begin(&format!("{} is set up", last.name));
        deployment.run(last, &["migrate"])?;
        deployment.serve(last)?;
        // No token counts of the second in which the list of those that are
        // revoked began, so that none does that was revoked before.
        thread::sleep(Duration::from_millis(1100));
        deployment.work(last)?;
        let settings = Settings::make(&deployment, last);
        let settings = settings.map_err(|why| account(&deployment, Some(&why)))?;
        Ok(Self {
            deployment,
            settings,
            people: Vec::new(),
        })
    }

    /// Takes a step, which `does` what it says while people ask, and which
    /// ends once every release that is there has answered all that they ask
    /// for, if it `covers` that. Then nobody has lost anything, and whatever
    /// the admin set up is there, at each release.
    fn step(
        &mut self,
        name: &str,
        covers: bool,
        does: impl FnOnce(&mut Deployment, &Person) -> Result<(), String>,
    ) -> Result<(), String> {
        let desk = self.deployment.desk.clone();
        desk.journal.begin(name);
        let crowd = Crowd::ask(&desk, &self.deployment.mail, mem::take(&mut self.people));
        let mut went = does(&mut self.deployment, &self.settings.admin);
        if covers && went.is_ok() {
            went = self.deployment.wait_until("each release has answered everything", || {
                desk.journal.failed() || desk.journal.missing(&desk.servers.releases(), &ASKED).is_empty()
            });
        }
        if desk.journal.failed() {
            thread::sleep(AFTERMATH);
        }
        self.people = crowd.rest();
        if went.is_err() || desk.journal.failed() {
            return Err(account(&self.deployment, went.err().as_deref()));
        }
        for server in desk.servers.all() {
            let desk = desk.at(&server);
            let mail = &*self.deployment.mail;
            let _ = self.settings.check(&desk);
            each(&mut self.people, |person| person.find_everything(&desk, mail));
        }
        if desk.journal.failed() {
            return Err(account(&self.deployment, None));
        }
        Ok(())
    }

    /// Only `new` runs, and nothing is left to do.
    fn end(self, new: &Release) -> Result<String, String> {
        let deployment = &self.deployment;
        let journal = &deployment.desk.journal;
        let waits = "SELECT count(*) FROM jobs.jobs WHERE run_at <= now()";
        deployment.wait_until("no job is due", || deployment.count(waits) == 0)?;
        for person in &self.people {
            person.got_every_email(&deployment.mail)?;
        }
        let kept: usize = self.people.iter().map(|person| person.files.len()).sum();
        deployment.wait_until("only the files that people kept are there", || {
            deployment.contents().len() == kept
        })?;
        let dead = deployment.count(ONE_DEAD_JOB);
        if dead != 1 {
            return Err(format!("{dead} jobs died, not only the one whose email was refused"));
        }
        let errors = deployment.errors();
        if !errors.is_empty() {
            return Err(format!("errors were logged:\n{}", errors.join("\n")));
        }
        deployment.run(new, &["keys", "check"])?;
        Ok(format!("{journal}\n{} people, who kept {kept} files", self.people.len()))
    }
}

/// What went wrong: in the requests, and `else_wrong`.
fn account(deployment: &Deployment, else_wrong: Option<&str>) -> String {
    let failures = deployment.desk.journal.failures(|id| deployment.logged(id));
    match else_wrong {
        Some(what) => format!("{failures}\n- {what}"),
        None => failures,
    }
}
