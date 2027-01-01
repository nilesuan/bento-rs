//! What a run measures, and what it checks.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    mem,
    net::{SocketAddr, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::bail;

use crate::{
    operations::Operation::{self, *},
    target::Target,
    traffic::{Outcome, Pace, Traffic, send},
};

/// How long to measure.
#[derive(Debug, Clone, Copy)]
pub struct Plan {
    /// How often each kind of request is measured, in turn with the others.
    pub rounds: usize,
    pub round: Duration,
    /// How long each rate of requests lasts, to find where answers slow down.
    pub step: Duration,
    pub flood: Duration,
}

impl Plan {
    pub const FULL: Self = Self {
        rounds: 5,
        round: Duration::from_secs(2),
        step: Duration::from_secs(4),
        flood: Duration::from_secs(5),
    };
    /// Enough to see that the load tests work, and to find a wrong answer.
    pub const QUICK: Self = Self {
        rounds: 1,
        round: Duration::from_millis(300),
        step: Duration::from_millis(500),
        flood: Duration::from_secs(1),
    };
}

/// Requests of one kind, or an app's mix of them, over some connections.
pub struct Load {
    pub name: &'static str,
    pub mix: &'static [Operation],
    pub connections: usize,
}

impl Load {
    const fn of(name: &'static str, mix: &'static [Operation]) -> Self {
        Self {
            name,
            mix,
            connections: 32,
        }
    }

    /// These requests, as fast as they are answered.
    fn traffic(&self) -> Traffic {
        Traffic {
            mix: self.mix,
            connections: self.connections,
            time: Duration::ZERO,
            pace: Pace::AsAnswered,
        }
    }
}

/// What an app sends: more reads than writes, and no sign-ins, of which there
/// is one for hundreds of requests.
const MIX: Load = Load::of(
    "An app's mix",
    &[
        ReadOrder,
        ListOrders,
        ReadOrder,
        ReadMe,
        ReadOrder,
        PlaceOrder,
        ReadOrder,
        QueryOrders,
        ReadOrder,
        ListOrders,
    ],
);

/// What is measured, each with nothing beside it.
pub const LOADS: [Load; 8] = [
    Load::of("Whether it runs", &[Live]),
    Load::of("Read oneself", &[ReadMe]),
    Load::of("Read an order", &[ReadOrder]),
    Load::of("List 20 orders", &[ListOrders]),
    Load::of("List 20 orders, GraphQL", &[QueryOrders]),
    Load::of("Place an order", &[PlaceOrder]),
    Load {
        name: "Sign in",
        mix: &[SignIn],
        connections: 8,
    },
    MIX,
];

/// The rates of requests to try, as shares of what the server answered of
/// [`MIX`] when each connection waited for its answer.
const SHARES: [f64; 7] = [0.1, 0.25, 0.5, 0.75, 0.9, 1.0, 1.1];

/// Over how many connections: more than are in use while the server keeps up.
const SPREAD: usize = 128;

/// How many requests a flood keeps waiting at once: some 50 for each
/// connection to the database, and half of the connections that the server
/// takes (`APP_MAX_CONNECTIONS`).
pub const FLOOD: usize = 512;

/// How many connections sign in while the reads beside them are measured.
pub const SIGN_INS: usize = 64;

/// How long `/health/live` may take: what asks for it, such as Kubernetes by
/// default, restarts a server that takes longer.
const ALIVE_WITHIN: Duration = Duration::from_secs(1);

/// A quick answer: what comes in is answered so for 99 requests in 100, for
/// as long as the server keeps up.
pub const QUICK: Duration = Duration::from_millis(100);

/// One kind of request, measured once.
#[derive(Debug, Clone, Copy)]
pub struct Round {
    pub a_second: f64,
    pub median: Duration,
    pub p99: Duration,
    /// The share of all the requests, those it refused too, that it answered
    /// within [`QUICK`], and right.
    pub quick: f64,
    /// The server's own CPU time for each request, if the system says.
    pub cpu: Option<Duration>,
}

/// What was measured of one server.
#[derive(Debug, Default)]
pub struct Results {
    /// The rounds of each of [`LOADS`].
    pub rounds: Vec<Vec<Round>>,
    /// The answers to each rate of requests.
    pub steps: Vec<Step>,
    pub flood: Option<Flood>,
    /// The most memory that it held at once, in bytes.
    pub memory: Option<u64>,
    /// What went wrong, whatever the machine.
    pub faults: Vec<String>,
}

/// What a server did with so many requests a second.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    pub came: f64,
    pub answers: Round,
    /// How many it refused, as it may from where more come in than it can
    /// take.
    pub refused: u64,
}

/// What a server did with more than it can take.
#[derive(Debug)]
pub struct Flood {
    pub answers: Round,
    pub refused: u64,
    /// The longest that `/health/live` took, if it answered each time.
    pub alive: Option<Duration>,
    /// A light load, before the flood and right after it.
    pub before: Round,
    pub after: Round,
    /// Reads, while others sign in as fast as they can.
    pub beside_sign_ins: Round,
    pub sign_ins_refused: u64,
}

impl Round {
    fn of(outcome: &mut Outcome, cpu: Option<Duration>) -> Self {
        outcome.times.sort_unstable();
        let answers = u32::try_from(outcome.times.len()).unwrap_or(u32::MAX);
        let quick = outcome.times.partition_point(|time| *time <= QUICK);
        let others: u64 = outcome.refused.values().chain(outcome.wrong.values()).sum();
        Self {
            a_second: outcome.a_second(),
            median: share(&outcome.times, 0.5),
            p99: share(&outcome.times, 0.99),
            quick: quick as f64 / (outcome.times.len() as f64 + others as f64).max(1.0),
            cpu: cpu.and_then(|cpu| cpu.checked_div(answers)),
        }
    }
}

/// The time within which `share` of `times`, sorted, were answered.
fn share(times: &[Duration], share: f64) -> Duration {
    let last = (times.len() as f64 * share).ceil() as usize;
    times
        .get(last.saturating_sub(1))
        .copied()
        .unwrap_or_default()
}

/// Measures `targets`, in turns, so that what else the machine does at a time
/// falls on all of them.
pub async fn measure(targets: Vec<Target>, plan: Plan) -> anyhow::Result<Vec<Results>> {
    let mut runs: Vec<Run> = targets
        .into_iter()
        .map(|target| Run::new(target, plan))
        .collect();

    eprintln!("Warming up");
    for run in &mut runs {
        let time = plan.round;
        run.send(Traffic {
            time,
            ..MIX.traffic()
        })
        .await?;
        run.results.rounds = LOADS.iter().map(|_| Vec::new()).collect();
    }
    for round in 0..plan.rounds {
        eprintln!("Round {} of {}", round + 1, plan.rounds);
        for (number, load) in LOADS.iter().enumerate() {
            for run in in_turn(&mut runs, round + number) {
                let time = plan.round;
                let answers = run
                    .send(Traffic {
                        time,
                        ..load.traffic()
                    })
                    .await?;
                if let Some(rounds) = run.results.rounds.get_mut(number) {
                    rounds.push(answers);
                }
            }
        }
    }
    let capacity = runs
        .iter()
        .filter_map(Run::capacity)
        .fold(f64::INFINITY, f64::min);
    if !capacity.is_normal() {
        let wrong = runs.iter().flat_map(|run| run.all.wrong.keys());
        let wrong: Vec<_> = wrong.map(String::as_str).collect();
        bail!("none of {} was answered: {}", MIX.name, wrong.join("; "));
    }
    for (number, share) in SHARES.into_iter().enumerate() {
        let came = capacity * share;
        eprintln!("{came:.0} requests a second");
        for run in in_turn(&mut runs, number) {
            let traffic = Traffic {
                connections: SPREAD,
                time: plan.step,
                pace: Pace::Arriving(came),
                ..MIX.traffic()
            };
            let (answers, refused) = if share < 1.0 {
                (run.send(traffic).await?, 0)
            } else {
                let (answers, refused) = run.send_more(traffic).await?;
                (answers, refused.values().sum())
            };
            run.results.steps.push(Step {
                came,
                answers,
                refused,
            });
        }
    }
    let mut results = Vec::with_capacity(runs.len());
    for mut run in runs {
        eprintln!("{FLOOD} requests at once");
        run.flood(capacity).await?;
        results.push(run.finish().await);
    }
    Ok(results)
}

/// `runs`, another one first each `time`.
fn in_turn(runs: &mut [Run], time: usize) -> impl Iterator<Item = &mut Run> {
    let first = time % runs.len().max(1);
    let (last, first) = runs.split_at_mut(first);
    first.iter_mut().chain(last)
}

/// The measuring of one server.
struct Run {
    target: Arc<Target>,
    plan: Plan,
    results: Results,
    /// What came of all that was sent, but for the times.
    all: Outcome,
}

impl Run {
    fn new(target: Target, plan: Plan) -> Self {
        Self {
            target: Arc::new(target),
            plan,
            results: Results::default(),
            all: Outcome::default(),
        }
    }

    /// The answers to `traffic`, no more than the server can take: it must
    /// answer each request, and right.
    async fn send(&mut self, traffic: Traffic) -> anyhow::Result<Round> {
        let (round, refused) = self.send_more(traffic).await?;
        self.all.add(Outcome {
            refused,
            ..Outcome::default()
        });
        Ok(round)
    }

    /// The answers to `traffic`, more than the server can take, and how many
    /// requests it refused, as it may, for each thing that it said. What it
    /// does answer must be right.
    async fn send_more(
        &mut self,
        traffic: Traffic,
    ) -> anyhow::Result<(Round, BTreeMap<String, u64>)> {
        let before = self.target.usage();
        let mut outcome = send(&self.target, traffic).await?;
        let cpu = self
            .target
            .usage()
            .zip(before)
            .map(|(after, before)| after.cpu.saturating_sub(before.cpu));
        let round = Round::of(&mut outcome, cpu);
        outcome.times = Vec::new();
        let refused = mem::take(&mut outcome.refused);
        self.all.add(outcome);
        Ok((round, refused))
    }

    /// What the server answered of [`MIX`], in a second.
    fn capacity(&self) -> Option<f64> {
        let mut rounds: Vec<f64> = self
            .results
            .rounds
            .last()?
            .iter()
            .map(|round| round.a_second)
            .collect();
        rounds.sort_unstable_by(f64::total_cmp);
        rounds.get(rounds.len() / 2).copied()
    }

    /// Sends more than the server can take, and looks at what it does with
    /// that, and what is left of it afterwards.
    async fn flood(&mut self, capacity: f64) -> anyhow::Result<()> {
        let light = Traffic {
            time: self.plan.step,
            pace: Pace::Arriving(capacity / 10.0),
            ..MIX.traffic()
        };
        let before = self.send(light).await?;

        let probe = Probe::start(self.target.address);
        let flood = Traffic {
            connections: FLOOD,
            time: self.plan.flood,
            ..MIX.traffic()
        };
        let flood = self.send_more(flood).await;
        let alive = probe.stop();
        let (answers, refused) = flood?;
        if let Err(fault) = &alive {
            let fault = format!("GET /health/live during a flood: {fault}");
            self.results.faults.push(fault);
        }

        let after = self.send(light).await?;
        // What slows one of them may be another program's work. A server that
        // does not recover is slow each time.
        let slow = |round: &Round| round.median > before.median * 3 + Duration::from_millis(10);
        let mut latest = after;
        for _ in 0..4 {
            if slow(&latest) {
                latest = self.send(light).await?;
            }
        }
        if slow(&latest) {
            self.results.faults.push(format!(
                "a light load still took {:?} at the median after a flood, and {:?} before it",
                latest.median, before.median
            ));
        }

        let sign_ins = Traffic {
            mix: &[SignIn],
            connections: SIGN_INS,
            pace: Pace::AsAnswered,
            ..light
        };
        let reads = Traffic {
            mix: &[ReadOrder],
            ..light
        };
        let (sign_ins, reads) =
            tokio::join!(send(&self.target, sign_ins), send(&self.target, reads));
        let (mut sign_ins, mut reads) = (sign_ins?, reads?);
        // They come faster than it can check passwords. The reads do not.
        let sign_ins_refused = mem::take(&mut sign_ins.refused).values().sum();
        let beside_sign_ins = Round::of(&mut reads, None);
        for mut outcome in [sign_ins, reads] {
            outcome.times = Vec::new();
            self.all.add(outcome);
        }

        self.results.flood = Some(Flood {
            answers,
            refused: refused.values().sum(),
            alive: alive.ok(),
            before,
            after,
            beside_sign_ins,
            sign_ins_refused,
        });
        Ok(())
    }

    /// Says what was wrong of all that came back, and looks for the orders
    /// that the server confirmed.
    async fn finish(mut self) -> Results {
        self.results.memory = self.target.usage().map(|usage| usage.memory);
        let faults = &mut self.results.faults;
        for (what, count) in &self.all.wrong {
            faults.push(format!("{count} times: {what}"));
        }
        for (what, count) in &self.all.refused {
            faults.push(format!(
                "{count} times, with no more than it can take: {what}"
            ));
        }
        let orders = self
            .target
            .check_orders(&self.all.placed, &self.all.in_doubt);
        faults.extend(
            orders
                .await
                .unwrap_or_else(|err| vec![format!("its orders could not be read: {err:#}")]),
        );
        self.results
    }
}

/// Asks for `/health/live` ten times a second, each time over a connection of
/// its own, as what restarts a server that hangs does: on a thread of its
/// own, so that the load it runs beside does not count.
struct Probe {
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<Result<Duration, String>>,
}

impl Probe {
    fn start(address: SocketAddr) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let mut longest = Duration::ZERO;
            loop {
                let start = Instant::now();
                let answer = alive(address);
                let took = start.elapsed();
                answer.map_err(|err| format!("{err}, after {took:?}"))?;
                // A connection and each part of an answer may take so long.
                if took > ALIVE_WITHIN {
                    return Err(format!("it took {took:?}"));
                }
                longest = longest.max(took);
                if stopped.load(Ordering::Relaxed) {
                    return Ok(longest);
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        Self { stop, thread }
    }

    /// The longest that an answer took, or what went wrong.
    fn stop(self) -> Result<Duration, String> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread
            .join()
            .unwrap_or_else(|_| Err("the thread that asks panicked".to_owned()))
    }
}

/// Fails unless the server says that it runs, without a pause of more than
/// [`ALIVE_WITHIN`].
fn alive(address: SocketAddr) -> std::io::Result<()> {
    let mut stream = TcpStream::connect_timeout(&address, ALIVE_WITHIN)?;
    stream.set_read_timeout(Some(ALIVE_WITHIN))?;
    stream
        .write_all(b"GET /health/live HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    if answer.starts_with("HTTP/1.1 200 ") {
        Ok(())
    } else {
        let status = answer.lines().next().unwrap_or("nothing");
        Err(std::io::Error::other(status.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};

    use super::*;

    /// Each part comes in time, and the last of them does not.
    #[test]
    fn a_server_must_have_said_in_time_that_it_runs() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let probe = Probe::start(listener.local_addr().unwrap());
        let (mut stream, _) = listener.accept().unwrap();
        // Else its end would be an error.
        let _ = stream.read(&mut [0; 1024]).unwrap();

        for part in ["HTTP/1.1 200 OK\r\n", "\r\n"] {
            thread::sleep(ALIVE_WITHIN * 3 / 5);
            stream.write_all(part.as_bytes()).unwrap();
        }
        drop(stream);

        let fault = probe.stop().unwrap_err();
        assert!(fault.starts_with("it took 1."), "{fault}");
    }
}
