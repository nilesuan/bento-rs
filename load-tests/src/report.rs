//! What a run found, as Markdown.

use std::{
    fmt::{self, Write},
    time::Duration,
};

use crate::run::{Flood, LOADS, Results, Round};

/// How much slower or faster a build must be to count, as a share: less than
/// what the same build differs from itself by, from run to run.
const COUNTS: f64 = 0.1;

/// With fewer rounds, chance alone puts all of one build's before the other's.
const ENOUGH_ROUNDS: usize = 3;

/// A quick answer: what comes in is answered so for 99 requests in 100, for
/// as long as the server keeps up.
const QUICK: Duration = Duration::from_millis(100);

/// What the report says of the run as a whole.
pub struct About {
    /// The programs, in the order of the results.
    pub programs: Vec<String>,
    pub when: String,
    pub machine: String,
}

/// How a build compares with another, for one kind of request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// By this share.
    Slower(f64),
    Faster(f64),
    /// No difference that all rounds agree on.
    Alike,
}

/// Compares `these` rounds with `those` of another build: the requests
/// answered in a second, and the server's CPU time for each. One of the two
/// is enough, since each misses something. A noisy machine moves the first
/// more, and the second leaves out the time that Postgres takes.
pub fn compare(these: &[Round], those: &[Round]) -> Verdict {
    if these.len().min(those.len()) < ENOUGH_ROUNDS {
        return Verdict::Alike;
    }
    // Both as a cost: the time for each request.
    let costs: [fn(&Round) -> Option<f64>; 2] = [
        |round| Some(1.0 / round.a_second),
        |round| Some(round.cpu?.as_secs_f64()),
    ];
    let mut verdict = Verdict::Alike;
    for cost in costs {
        let these: Vec<f64> = these.iter().filter_map(cost).collect();
        let those: Vec<f64> = those.iter().filter_map(cost).collect();
        let (Some(this), Some(that)) = (middle(&these), middle(&those)) else {
            continue;
        };
        let all_above = |above: &[f64], below: &[f64]| {
            let least = above.iter().copied().fold(f64::INFINITY, f64::min);
            below.iter().all(|cost| *cost < least)
        };
        let change = this / that - 1.0;
        if change >= COUNTS && all_above(&these, &those) {
            return Verdict::Slower(change);
        }
        if change <= -COUNTS && all_above(&those, &these) {
            verdict = Verdict::Faster(-change);
        }
    }
    verdict
}

/// The kinds of requests that the first build answers slower than the second.
pub fn slower(results: &[Results]) -> Vec<String> {
    let [this, that] = results else {
        return Vec::new();
    };
    LOADS
        .iter()
        .zip(this.rounds.iter().zip(&that.rounds))
        .filter_map(|(load, (these, those))| match compare(these, those) {
            Verdict::Slower(share) => Some(format!("{}: {:.0}% slower", load.name, share * 100.0)),
            _ => None,
        })
        .collect()
}

/// The middle one of `values`.
fn middle(values: &[f64]) -> Option<f64> {
    let mut values = values.to_vec();
    values.sort_unstable_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// The middle of what `value` says of `rounds`.
fn middle_time(rounds: &[Round], value: impl Fn(&Round) -> Option<Duration>) -> Option<Duration> {
    let times: Vec<f64> = rounds
        .iter()
        .filter_map(|round| Some(value(round)?.as_secs_f64()))
        .collect();
    middle(&times).map(Duration::from_secs_f64)
}

pub fn write(about: &About, results: &[Results], out: &mut String) -> fmt::Result {
    let [program, others @ ..] = about.programs.as_slice() else {
        return Ok(());
    };
    write!(out, "# Load test of {program}")?;
    if let [other] = others {
        write!(out, ", beside {other}")?;
    }
    writeln!(out, "\n\n{}, on {}.\n", about.when, about.machine)?;
    let faults: Vec<_> = results
        .iter()
        .zip(&about.programs)
        .flat_map(|(results, program)| results.faults.iter().map(move |fault| (program, fault)))
        .collect();
    if faults.is_empty() {
        writeln!(
            out,
            "Every answer was right, with more requests than it can take too, and every order \
             that it confirmed is there, once.\n"
        )?;
    } else {
        writeln!(out, "**Went wrong:**\n")?;
        for (program, fault) in faults {
            writeln!(out, "- {program}: {fault}")?;
        }
        writeln!(out)?;
    }
    handles(results, out)?;
    slows_down(results, out)?;
    takes_more(about, results, out)
}

fn handles(results: &[Results], out: &mut String) -> fmt::Result {
    writeln!(
        out,
        "## What it handles\n\n\
         Each connection sends its next request once the last is answered. The middle of {} \
         rounds.\n",
        results
            .first()
            .and_then(|results| results.rounds.first())
            .map_or(0, Vec::len),
    )?;
    let comparing = results.len() > 1;
    write!(out, "| Requests | Connections |")?;
    for which in builds(results) {
        write!(
            out,
            " A second{which} | Median{which} | 99 in 100 within{which} | CPU a request{which} |"
        )?;
    }
    writeln!(out, "{}", if comparing { " Verdict |" } else { "" })?;
    writeln!(
        out,
        "| --- | ---: |{}{}",
        " ---: | ---: | ---: | ---: |".repeat(results.len()),
        if comparing { " --- |" } else { "" }
    )?;
    for (number, load) in LOADS.iter().enumerate() {
        write!(out, "| {} | {} |", load.name, load.connections)?;
        let mut of_all = results
            .iter()
            .filter_map(|results| results.rounds.get(number));
        for rounds in of_all.clone() {
            let a_second: Vec<f64> = rounds.iter().map(|round| round.a_second).collect();
            write!(
                out,
                " {} | {} | {} | {} |",
                count(middle(&a_second).unwrap_or_default()),
                milliseconds(middle_time(rounds, |round| Some(round.median))),
                milliseconds(middle_time(rounds, |round| Some(round.p99))),
                milliseconds(middle_time(rounds, |round| round.cpu)),
            )?;
        }
        if let (Some(these), Some(those)) = (of_all.next(), of_all.next()) {
            match compare(these, those) {
                Verdict::Slower(share) => write!(out, " **{:.0}% slower** |", share * 100.0)?,
                Verdict::Faster(share) => write!(out, " {:.0}% faster |", share * 100.0)?,
                Verdict::Alike => write!(out, " alike |")?,
            }
        }
        writeln!(out)?;
    }
    writeln!(out)
}

fn slows_down(results: &[Results], out: &mut String) -> fmt::Result {
    writeln!(
        out,
        "## Where it slows down\n\n\
         An app's mix of requests, which come in at a steady rate whether or not the earlier \
         ones are answered. An answer's time counts from when its request came in.\n"
    )?;
    write!(out, "| Come in a second |")?;
    for which in builds(results) {
        write!(
            out,
            " Answered a second{which} | Median{which} | 99 in 100 within{which} |"
        )?;
    }
    writeln!(
        out,
        "\n| ---: |{}",
        " ---: | ---: | ---: |".repeat(results.len())
    )?;
    let steps = results.first().map_or(0, |results| results.steps.len());
    for number in 0..steps {
        for (column, results) in results.iter().enumerate() {
            let Some((a_second, answers)) = results.steps.get(number) else {
                continue;
            };
            if column == 0 {
                write!(out, "| {} |", count(*a_second))?;
            }
            write!(
                out,
                " {} | {} | {} |",
                count(answers.a_second),
                milliseconds(Some(answers.median)),
                milliseconds(Some(answers.p99)),
            )?;
        }
        writeln!(out)?;
    }
    writeln!(out)?;
    for (which, results) in builds(results).zip(results) {
        let keeps_up = results
            .steps
            .iter()
            .take_while(|(_, answers)| answers.p99 <= QUICK)
            .last();
        match keeps_up {
            Some((a_second, _)) => writeln!(
                out,
                "Up to {} requests a second{which}, 99 in 100 were answered within {} ms.\n",
                count(*a_second),
                QUICK.as_millis(),
            )?,
            None => writeln!(
                out,
                "At none of these rates{which} were 99 in 100 answered within {} ms.\n",
                QUICK.as_millis(),
            )?,
        }
    }
    Ok(())
}

fn takes_more(about: &About, results: &[Results], out: &mut String) -> fmt::Result {
    writeln!(out, "## With more than it can take\n")?;
    for (program, results) in about.programs.iter().zip(results) {
        let Some(Flood {
            answers,
            refused,
            alive,
            before,
            after,
            beside_sign_ins,
        }) = &results.flood
        else {
            continue;
        };
        let median = |round: &Round| milliseconds(Some(round.median));
        let p99 = |round: &Round| milliseconds(Some(round.p99));
        writeln!(
            out,
            "{program}:\n\n\
             - With 512 requests waiting at once, it answered {} a second, half of them within {} \
             and 99 in 100 within {}. It refused {refused}. `/health/live` answered within {} \
             all the while.\n\
             - A light load took {} at the median before that, and {} right after.\n\
             - While 64 connections signed in as fast as they could, others read an order in {} \
             at the median, 99 in 100 within {}.\n\
             - The most memory that it held: {}.\n",
            count(answers.a_second),
            median(answers),
            p99(answers),
            alive.map_or_else(|| "no longer".to_owned(), |alive| milliseconds(Some(alive))),
            median(before),
            median(after),
            median(beside_sign_ins),
            p99(beside_sign_ins),
            results.memory.map_or_else(
                || "not measured".to_owned(),
                |bytes| format!("{} MB", bytes / 1_000_000)
            ),
        )?;
    }
    Ok(())
}

/// What each build is called in a table's header: nothing if there is one.
fn builds(results: &[Results]) -> impl Iterator<Item = &'static str> {
    let names: &[_] = if results.len() > 1 {
        &[", this", ", that"]
    } else {
        &[""]
    };
    names.iter().copied()
}

/// `number` without what is noise in it: three digits that count, with commas.
fn count(number: f64) -> String {
    let digits = number.abs().max(1.0).log10().floor() as i32;
    let unit = 10_f64.powi((digits - 2).max(0));
    let number = ((number / unit).round() * unit) as u64;
    let digits = number.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

fn milliseconds(time: Option<Duration>) -> String {
    let Some(time) = time else {
        return "not measured".to_owned();
    };
    let time = time.as_secs_f64() * 1000.0;
    match time {
        ..0.1 => format!("{time:.3} ms"),
        ..10.0 => format!("{time:.2} ms"),
        _ => format!("{time:.0} ms"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rounds that answered so many requests a second, for so many
    /// microseconds of CPU each.
    fn rounds(of: &[(f64, u64)]) -> Vec<Round> {
        of.iter()
            .map(|(a_second, cpu)| Round {
                a_second: *a_second,
                median: Duration::ZERO,
                p99: Duration::ZERO,
                cpu: Some(Duration::from_micros(*cpu)),
            })
            .collect()
    }

    #[test]
    fn a_build_is_slower_when_all_its_rounds_are_and_by_enough() {
        let before = rounds(&[(1000.0, 500), (1010.0, 505), (990.0, 495)]);
        let verdict = |of| compare(&rounds(of), &before);

        let slower = verdict(&[(800.0, 500), (810.0, 500), (790.0, 500)]);
        assert!(matches!(slower, Verdict::Slower(share) if (0.24..0.26).contains(&share)));
        let costlier = verdict(&[(1000.0, 600), (1000.0, 610), (1000.0, 590)]);
        assert!(matches!(costlier, Verdict::Slower(share) if (0.19..0.21).contains(&share)));
        let faster = verdict(&[(1000.0, 400), (1000.0, 410), (1000.0, 390)]);
        assert!(matches!(faster, Verdict::Faster(share) if (0.19..0.21).contains(&share)));

        assert_eq!(
            verdict(&[(950.0, 500), (955.0, 500), (945.0, 500)]),
            Verdict::Alike,
            "5% is no more than noise"
        );
        assert_eq!(
            verdict(&[(800.0, 500), (1000.0, 500), (790.0, 500)]),
            Verdict::Alike,
            "one round says otherwise"
        );
        assert_eq!(
            verdict(&[(500.0, 900), (500.0, 900)]),
            Verdict::Alike,
            "too few rounds to say"
        );
    }

    /// Slower to answer and cheaper for the server, as when a change moves
    /// work into Postgres.
    #[test]
    fn slower_wins_over_faster() {
        let before = rounds(&[(1000.0, 500), (1010.0, 505), (990.0, 495)]);
        let after = rounds(&[(700.0, 300), (710.0, 300), (690.0, 300)]);

        assert!(matches!(compare(&after, &before), Verdict::Slower(_)));
    }

    #[test]
    fn numbers_show_what_counts_of_them() {
        assert_eq!(count(1_234_567.0), "1,230,000");
        assert_eq!(count(3785.66), "3,790");
        assert_eq!(count(99.6), "100");
        assert_eq!(count(7.4), "7");
        assert_eq!(count(0.0), "0");
        assert_eq!(milliseconds(Some(Duration::from_micros(38))), "0.038 ms");
        assert_eq!(milliseconds(Some(Duration::from_micros(8310))), "8.31 ms");
        assert_eq!(milliseconds(Some(Duration::from_millis(525))), "525 ms");
        assert_eq!(milliseconds(None), "not measured");
    }
}
