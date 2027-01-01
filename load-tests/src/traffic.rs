//! Sends requests, and notes how long each answer took.

use std::{
    collections::BTreeMap,
    iter,
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use tokio::{sync::Semaphore, task::JoinSet};

use crate::{
    client::Connection,
    operations::{Answer, Operation},
    target::Target,
};

/// What to send.
#[derive(Debug, Clone, Copy)]
pub struct Traffic {
    /// Sent in turn, again and again.
    pub mix: &'static [Operation],
    /// How many requests can be on their way at once.
    pub connections: usize,
    pub time: Duration,
    pub pace: Pace,
}

#[derive(Debug, Clone, Copy)]
pub enum Pace {
    /// Each connection sends its next request once the last is answered: as
    /// many a second as the server answers.
    AsAnswered,
    /// So many requests come in a second, each when it comes, as people's do,
    /// who do not wait for each other. A slow answer holds up none of them,
    /// so what the server falls behind by shows.
    Arriving(f64),
}

/// What came of it.
#[derive(Debug, Default)]
pub struct Outcome {
    /// How long each right answer took, from when its request was due: a
    /// request that waits for a free connection waits for the server too.
    /// Counted from when it was sent, the wait would show nowhere
    /// ("coordinated omission").
    pub times: Vec<Duration>,
    /// From the first request to the last answer.
    pub took: Duration,
    /// How many requests the server refused, for each thing that it said.
    pub refused: BTreeMap<String, u64>,
    /// How many answers were wrong, for each thing that was.
    pub wrong: BTreeMap<String, u64>,
    /// The orders that the server confirmed: whose, and which.
    pub placed: Vec<(usize, String)>,
    /// Who sent an order that it did not confirm, and may have placed.
    pub in_doubt: Vec<usize>,
}

impl Outcome {
    /// The right answers in a second.
    pub fn a_second(&self) -> f64 {
        self.times.len() as f64 / self.took.as_secs_f64()
    }

    pub fn add(&mut self, other: Self) {
        self.times.extend(other.times);
        self.placed.extend(other.placed);
        self.in_doubt.extend(other.in_doubt);
        for (all, more) in [
            (&mut self.refused, other.refused),
            (&mut self.wrong, other.wrong),
        ] {
            for (what, count) in more {
                *all.entry(what).or_default() += count;
            }
        }
    }
}

/// Sends `traffic` to `target`, until each request is answered.
pub async fn send(target: &Arc<Target>, traffic: Traffic) -> anyhow::Result<Outcome> {
    // Opened first: what is measured is the requests.
    let mut connections = Vec::with_capacity(traffic.connections);
    for _ in 0..traffic.connections {
        connections.push(Connection::open(target.address).await?);
    }
    let start = Instant::now();
    let due = Arc::new(Due::new(&traffic, start));

    let mut workers = JoinSet::new();
    for connection in connections {
        workers.spawn(work(
            Arc::clone(target),
            traffic.mix,
            Arc::clone(&due),
            connection,
        ));
    }
    let mut outcome = Outcome::default();
    while let Some(worked) = workers.join_next().await {
        outcome.add(worked?);
    }
    outcome.took = start.elapsed();
    Ok(outcome)
}

/// Sends the requests that are due over one connection, one at a time.
async fn work(
    target: Arc<Target>,
    mix: &'static [Operation],
    due: Arc<Due>,
    mut connection: Connection,
) -> Outcome {
    let mut outcome = Outcome::default();
    let (Some(users), Some(kinds)) = (
        NonZeroUsize::new(target.users.len()),
        NonZeroUsize::new(mix.len()),
    ) else {
        return outcome;
    };
    while let Some((number, since)) = due.next().await {
        // The number of users is a prime, so each comes to send each kind.
        let whose = number % users;
        let (Some(&operation), Some(user)) = (mix.get(number % kinds), target.users.get(whose))
        else {
            break;
        };
        let request = operation.request(user);
        let answer = match connection.send(request).await {
            Ok((status, body)) => operation.judge(user, status, &body),
            Err(err) => {
                match Connection::open(target.address).await {
                    Ok(another) => connection = another,
                    // Not at once again: nothing listens, for now.
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
                Answer::Wrong(format!("{}: no answer: {err:#}", operation.name()))
            }
        };
        if operation == Operation::PlaceOrder && answer.leaves_in_doubt() {
            outcome.in_doubt.push(whose);
        }
        match answer {
            Answer::Right(order) => {
                outcome.times.push(since.elapsed());
                outcome.placed.extend(order.map(|order| (whose, order)));
            }
            Answer::Refused(what) => *outcome.refused.entry(what).or_default() += 1,
            Answer::Wrong(what) => *outcome.wrong.entry(what).or_default() += 1,
        }
    }
    outcome
}

/// Which request is next, and when it was due.
struct Due {
    next: AtomicUsize,
    pace: DuePace,
}

enum DuePace {
    Until(Instant),
    At {
        moments: Vec<Instant>,
        /// A permit for each request that has come and that no connection has
        /// taken yet.
        come: Arc<Semaphore>,
    },
}

impl Due {
    fn new(traffic: &Traffic, start: Instant) -> Self {
        let pace = match traffic.pace {
            Pace::AsAnswered => DuePace::Until(start + traffic.time),
            Pace::Arriving(a_second) => {
                let moments: Vec<_> = arrivals(a_second, traffic.time)
                    .map(|after| start + after)
                    .collect();
                let come = Arc::new(Semaphore::new(0));
                let (clock, permits) = (moments.clone(), Arc::clone(&come));
                let connections = traffic.connections;
                // A thread of its own: tokio's timer counts in milliseconds,
                // which is as long as many an answer takes.
                thread::spawn(move || {
                    for moment in clock {
                        thread::sleep(moment.saturating_duration_since(Instant::now()));
                        permits.add_permits(1);
                    }
                    // Each worker then hears that there is no more.
                    permits.add_permits(connections);
                });
                DuePace::At { moments, come }
            }
        };
        Self {
            next: AtomicUsize::new(0),
            pace,
        }
    }

    async fn next(&self) -> Option<(usize, Instant)> {
        match &self.pace {
            DuePace::Until(end) => {
                let now = Instant::now();
                (now < *end).then(|| (self.next.fetch_add(1, Ordering::Relaxed), now))
            }
            DuePace::At { moments, come } => {
                come.acquire().await.ok()?.forget();
                let number = self.next.fetch_add(1, Ordering::Relaxed);
                moments.get(number).map(|moment| (number, *moment))
            }
        }
    }
}

/// When requests come, as long after the start, for `time`: `a_second` of
/// them on average, each at random, the same for every run.
fn arrivals(a_second: f64, time: Duration) -> impl Iterator<Item = Duration> {
    let mut random = 0_u64;
    let mut after = 0.0;
    iter::repeat_with(move || {
        // SplitMix64, whose top 53 bits make a number from 0 up to 1.
        random = random.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut bits = random;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        bits ^= bits >> 31;
        let share = (bits >> 11) as f64 / (1_u64 << 53) as f64;
        // The gaps between things that come at random are spread so.
        after += -(1.0 - share).ln() / a_second;
        after
    })
    .take_while(move |after| *after < time.as_secs_f64())
    .map(Duration::from_secs_f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_come_at_random_as_many_as_asked_and_the_same_in_each_run() {
        let came = |a_second| arrivals(a_second, Duration::from_secs(4)).collect::<Vec<_>>();

        let thousand = came(1000.0);

        assert_eq!(thousand, came(1000.0));
        // Within three times what chance moves the count by, its square root.
        assert!((3810..4190).contains(&thousand.len()), "{}", thousand.len());
        let hundred = came(100.0).len();
        assert!((340..460).contains(&hundred), "{hundred}");
        assert!(thousand.is_sorted());
        assert!(thousand.last().unwrap() < &Duration::from_secs(4));
        // Where the gaps between them are random, 63 in 100 are shorter than
        // they are on average.
        let short = thousand
            .windows(2)
            .filter(|two| two[1] - two[0] < Duration::from_millis(1))
            .count();
        assert!((0.60..0.66).contains(&(short as f64 / thousand.len() as f64)));
    }
}
