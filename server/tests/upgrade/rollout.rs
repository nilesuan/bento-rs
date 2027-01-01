//! The steps of an upgrade, of the way back and of the way forward again,
//! each taken while people go on asking.

use std::{mem, thread, time::Duration};

use crate::{
    deployment::Deployment,
    people::{ASKED, Crowd, Person, each},
    releases::{Release, for_good},
    requests::{Desk, Failed, Request},
    settings::Settings,
};

/// Once something has gone wrong, how long people go on, so that the account
/// says what else does.
const AFTERMATH: Duration = Duration::from_secs(1);

/// A deployment that goes from the last release to this version.
pub struct Rollout<'r> {
    last: &'r Release,
    new: &'r Release,
    deployment: Deployment,
    settings: Settings,
    people: Vec<Person>,
}

impl<'r> Rollout<'r> {
    /// One on a new database, which `test` names. `last` runs alone, and has
    /// been set up and used. Then `new` migrates.
    ///
    /// This and every step fail with an account of what went wrong first: in
    /// which step, by which release, and in which request.
    pub fn migrated(test: &str, last: &'r Release, new: &'r Release) -> Result<Self, String> {
        let mut deployment = Deployment::new(test);
        deployment
            .desk
            .journal
            .begin(&format!("{} is set up", last.name));
        deployment.run(last, &["migrate"])?;
        deployment.serve(last)?;
        // No token counts of the second in which the list of those that are
        // revoked began, so that none does that was revoked before.
        thread::sleep(Duration::from_millis(1100));
        deployment.work(last)?;
        let settings = Settings::make(&deployment, last);
        let settings = settings.map_err(|why| went_wrong(&deployment, Some(&why)))?;
        let mut rollout = Self {
            last,
            new,
            deployment,
            settings,
            people: Vec::new(),
        };
        rollout.step(&format!("{} alone", last.name), true, |_, _| Ok(()))?;
        let migrates = format!("{} alone, while {} migrates", last.name, new.name);
        // As an operator does, before any server of `new` starts.
        rollout.step(&migrates, false, |deployment, _| {
            deployment.run(new, &["migrations"])?;
            deployment.run(new, &["migrate"])?;
            // Of each: its module, its version, where it stands, and what it
            // is called.
            let listed = deployment.run(new, &["migrations"])?;
            let left = |line: &&str| line.split('\t').nth(2) != Some("applied");
            match listed.lines().find(left) {
                Some(left) => Err(format!("`migrate` left this: {left}")),
                None => Ok(()),
            }
        })?;
        Ok(rollout)
    }

    /// The last release goes on alone, on the tables of this version. They
    /// have changed by `sql` more, which `what` says in words, if anything.
    pub fn goes_on(&mut self, what: &str, sql: &str) -> Result<(), String> {
        let name = format!(
            "{} alone, on the tables of {}{what}",
            self.last.name, self.new.name
        );
        self.step(&name, true, |deployment, _| {
            deployment.sql(sql);
            Ok(())
        })
    }

    pub fn sql(&self, sql: &str) {
        self.deployment.sql(sql);
    }

    /// This version takes over, the last release does again, and then this
    /// version, for good. Nothing is left to do then. How it all went.
    pub fn there_and_back(mut self) -> Result<String, String> {
        let (last, new) = (self.last, self.new);
        for (way, from, to) in [
            ("", last, new),
            ("back: ", new, last),
            ("again: ", last, new),
        ] {
            let beside = format!("{way}{} beside {}", to.name, from.name);
            self.step(&beside, true, |deployment, admin| {
                deployment.serve(to)?;
                hand_over(deployment, admin, from, to)
            })?;
            let alone = format!("{way}{} alone", to.name);
            self.step(&alone, true, |deployment, _| deployment.stop(from, "serve"))?;
        }
        let Some((told, after)) = for_good() else {
            return self.end(new);
        };
        self.step(&format!("{} alone", after.name), true, |deployment, _| {
            deployment.run(new, told)?;
            deployment.serve(&after)?;
            deployment.stop(new, "work")?;
            deployment.work(&after)?;
            deployment.stop(new, "serve")?;
            deployment.run(&after, told).map(drop)
        })?;
        self.end(&after)
    }

    /// Takes a step: `does` what the step is about, while people ask. It ends
    /// once every release that is there has answered each thing that they
    /// ask for, if it `covers` that. Nobody has lost anything then, and all
    /// that the admin set up is there, at each release.
    fn step(
        &mut self,
        name: &str,
        covers: bool,
        does: impl FnOnce(&mut Deployment, &Person) -> Result<(), String>,
    ) -> Result<(), String> {
        let desk = self.deployment.desk.clone();
        let journal = &*desk.journal;
        journal.begin(name);
        let crowd = Crowd::ask(&desk, &self.deployment.mail, mem::take(&mut self.people));
        let mut went = does(&mut self.deployment, &self.settings.admin);
        if covers && went.is_ok() {
            let releases = desk.servers.releases();
            went = self
                .deployment
                .wait_until("each release has answered everything", || {
                    journal.failed() || journal.answered(&releases, &ASKED)
                });
        }
        if journal.failed() {
            thread::sleep(AFTERMATH);
        }
        self.people = crowd.rest();
        if went.is_ok() && !journal.failed() {
            for server in desk.servers.all() {
                let desk = desk.at(&server);
                let mail = &*self.deployment.mail;
                // The journal has what is wrong.
                let _ = self.settings.check(&desk);
                each(&mut self.people, |person| {
                    person.find_everything(&desk, mail)
                });
            }
        }
        if went.is_err() || journal.failed() {
            return Err(went_wrong(&self.deployment, went.err().as_deref()));
        }
        Ok(())
    }

    /// What has to be so at the end, when `stays` runs alone.
    fn end(self, stays: &Release) -> Result<String, String> {
        let deployment = &self.deployment;
        // A job that was tried has to end. Others wait for their time, as the
        // last pass over a deleted user's data does.
        let under_way = "SELECT count(*) FROM jobs.jobs WHERE attempts > 0 OR run_at <= now()";
        deployment.wait_until("all jobs are done", || deployment.count(under_way) == 0)?;
        let missing = || {
            let mut people = self.people.iter();
            people.find_map(|person| person.got_every_email(&deployment.mail).err())
        };
        deployment
            .wait_until("people have every email", || missing().is_none())
            .map_err(|waited| format!("{}; {waited}", missing().unwrap_or_default()))?;
        let kept: usize = self.people.iter().map(|person| person.files.len()).sum();
        let contents = deployment.contents().len();
        if contents != kept {
            return Err(format!(
                "people kept {kept} files, and the store {contents}"
            ));
        }
        let dead = deployment.count(Settings::DEAD_JOBS);
        if dead != 1 {
            return Err(format!(
                "{dead} jobs died, and not only that of the refused email"
            ));
        }
        // But for what is said of that job.
        let errors = deployment
            .errors()
            .filter(|line| !line.contains("the job died"));
        let errors: Vec<_> = errors.collect();
        if !errors.is_empty() {
            return Err(format!("errors were logged:\n{}", errors.join("\n")));
        }
        deployment.run(stays, &["keys", "check"])?;
        let people = self.people.len();
        Ok(format!(
            "{}\n{people} people, who kept {kept} files",
            deployment.desk.journal
        ))
    }
}

/// The worker of `from` stops, its server leaves some jobs, and the worker of
/// `to` does them.
fn hand_over(
    deployment: &mut Deployment,
    admin: &Person,
    from: &Release,
    to: &Release,
) -> Result<(), String> {
    deployment.stop(from, "work")?;
    let desk = deployment.desk.at(&deployment.server(from));
    let left = Errands::leave(&desk, deployment, admin);
    let left = left.map_err(|Failed| format!("what {} leaves to do", from.name))?;
    deployment.work(to)?;
    let what = format!("{} has done the jobs that {} left", to.name, from.name);
    deployment.wait_until(&what, || left.are_done(deployment))
}

/// What one release leaves to the worker of the other.
struct Errands {
    /// Somebody who waits for two emails.
    waits: Person,
    /// Somebody whom an admin has deleted, and whose orders have to go.
    gone: Person,
    /// The files of either, whose contents have to go.
    contents: Vec<String>,
}

impl Errands {
    fn leave(desk: &Desk, deployment: &Deployment, admin: &Person) -> Result<Self, Failed> {
        let mail = &*deployment.mail;
        let name = uuid::Uuid::now_v7().simple();
        let mut waits = Person::sign_up(desk, &format!("waits-{name}"))?;
        waits.upload(desk, mail)?;
        let mut contents: Vec<_> = waits.files.keys().cloned().collect();
        waits.delete_file(desk)?;
        waits.reset_password(desk, mail)?;
        let mut gone = Person::sign_up(desk, &format!("goes-{name}"))?;
        gone.order(desk, mail)?;
        gone.upload(desk, mail)?;
        contents.extend(gone.files.keys().cloned());
        desk.ask(
            &Request::delete(&format!("/users/{}", gone.id), &admin.token),
            204,
        )?;
        gone.is_out(desk)?;
        Ok(Self {
            waits,
            gone,
            contents,
        })
    }

    fn are_done(&self, deployment: &Deployment) -> bool {
        let gone = &self.gone.id;
        let orders = format!("SELECT count(*) FROM orders.orders WHERE customer_id = '{gone}'");
        let kept = deployment.contents();
        self.waits.got_every_email(&deployment.mail).is_ok()
            && !self.contents.iter().any(|content| kept.contains(content))
            && deployment.count(&orders) == 0
    }
}

/// What went wrong: in the requests, and `beside` them.
fn went_wrong(deployment: &Deployment, beside: Option<&str>) -> String {
    let failures = deployment.desk.journal.failures(|id| deployment.logged(id));
    let beside = beside.map(|what| format!("\n- {what}"));
    failures + &beside.unwrap_or_default()
}
