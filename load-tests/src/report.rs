//! What a run found, as Markdown.

use std::{
    fmt::{self, Write},
    time::Duration,
};

use crate::run::{FLOOD, Flood, LOADS, QUICK, Results, Round, SIGN_INS};

/// How much slower or faster a build must be to count, as a share: more than
/// the same build differs from itself by, measured twice.
const COUNTS: f64 = 0.1;

/// With fewer rounds, chance alone puts all of one build's before the other's.
const ENOUGH_ROUNDS: usize = 3;

/// What the report says of the run as a whole.
pub struct About {
    /// The programs, in the order of the results.
    pub programs: Vec<String>,
    pub when: String,
    pub machine: String,
}

/// How a build compares with another, for one kind of request.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// It is slower, or costs more, as these words say.
    Worse(String),
    Better(String),
    /// No difference that all rounds agree on.
    Alike,
    TooFewRounds,
}

/// Compares `these` rounds with `those` of another build: the requests
/// answered in a second, and the server's CPU time for each. Each of the two
/// misses something: a noisy machine moves the first more, and the second
/// leaves out the time that Postgres takes.
pub fn compare(these: &[Round], those: &[Round]) -> Verdict {
    type Measure = fn(&Round) -> Option<f64>;
    type Says = (fn(String) -> Verdict, &'static str);
    // What more of each means, and what less.
    const MEASURES: [(Measure, Says, Says); 2] = [
        (
            |round| Some(round.a_second),
            (Verdict::Better, "faster"),
            (Verdict::Worse, "slower"),
        ),
        (
            |round| Some(round.cpu?.as_secs_f64()),
            (Verdict::Worse, "more CPU"),
            (Verdict::Better, "less CPU"),
        ),
    ];
    if these.len().min(those.len()) < ENOUGH_ROUNDS {
        return Verdict::TooFewRounds;
    }
    let mut verdict = Verdict::Alike;
    for (measure, more, less) in MEASURES {
        let these: Vec<f64> = these.iter().filter_map(measure).collect();
        let those: Vec<f64> = those.iter().filter_map(measure).collect();
        let (Some(this), Some(that)) = (middle(&these), middle(&those)) else {
            continue;
        };
        let change = this / that - 1.0;
        let (verdict_of, what) = if change >= COUNTS && all_above(&these, &those) {
            more
        } else if change <= -COUNTS && all_above(&those, &these) {
            less
        } else {
            continue;
        };
        let found = verdict_of(format!("{:.0}% {what}", change.abs() * 100.0));
        if matches!(found, Verdict::Worse(_)) {
            return found;
        }
        if verdict == Verdict::Alike {
            verdict = found;
        }
    }
    verdict
}

/// Whether each of `high` is above each of `low`.
fn all_above(high: &[f64], low: &[f64]) -> bool {
    high.iter().all(|high| low.iter().all(|low| high > low))
}

/// The kinds of requests that the first build answers slower than the second,
/// or at a higher cost.
pub fn worse(results: &[Results]) -> Vec<String> {
    let [this, that] = results else {
        return Vec::new();
    };
    LOADS
        .iter()
        .zip(this.rounds.iter().zip(&that.rounds))
        .filter_map(|(load, (these, those))| match compare(these, those) {
            Verdict::Worse(by) => Some(format!("{}: {by}", load.name)),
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
    if !others.is_empty() {
        writeln!(
            out,
            "\"This\" is the first of the two, and \"that\" the other.\n"
        )?;
    }
    if rounds(results) < ENOUGH_ROUNDS {
        writeln!(
            out,
            "A quick look, to see that all works: its numbers say little.\n"
        )?;
    }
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
         Each connection sends its next request once the last is answered.{}\n",
        match rounds(results) {
            ..ENOUGH_ROUNDS => String::new(),
            rounds => format!(" The middle of {rounds} rounds."),
        }
    )?;
    let comparing = results.len() > 1;
    write!(out, "| Requests | Connections |")?;
    for of in headers(results) {
        write!(
            out,
            " A second{of} | Median{of} | 99 in 100 within{of} | CPU a request{of} |"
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
                Verdict::Worse(by) => write!(out, " **{by}** |")?,
                Verdict::Better(by) => write!(out, " {by} |")?,
                Verdict::Alike => write!(out, " alike |")?,
                Verdict::TooFewRounds => write!(out, " too few rounds to say |")?,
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
    for of in headers(results) {
        write!(
            out,
            " Answered a second{of} | Median{of} | 99 in 100 within{of} |"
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
            let Some(step) = results.steps.get(number) else {
                continue;
            };
            if column == 0 {
                write!(out, "| {} |", count(step.came))?;
            }
            write!(out, " {}", count(step.answers.a_second))?;
            if step.refused > 0 {
                write!(out, ", {} refused", step.refused)?;
            }
            write!(
                out,
                " | {} | {} |",
                milliseconds(Some(step.answers.median)),
                milliseconds(Some(step.answers.p99)),
            )?;
        }
        writeln!(out)?;
    }
    writeln!(out)?;
    let builds: &[_] = match results {
        [_] => &[""],
        _ => &["This: ", "That: "],
    };
    for (build, results) in builds.iter().zip(results) {
        let keeps_up = results
            .steps
            .iter()
            .take_while(|step| step.answers.quick >= 0.99)
            .last();
        match keeps_up {
            Some(step) => writeln!(
                out,
                "{build}99 in 100 were answered within {} ms up to {} requests a second.\n",
                QUICK.as_millis(),
                count(step.came),
            )?,
            None => writeln!(
                out,
                "{build}at none of these rates were 99 in 100 answered within {} ms.\n",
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
            sign_ins_refused,
        }) = &results.flood
        else {
            continue;
        };
        let median = |round: &Round| milliseconds(Some(round.median));
        let p99 = |round: &Round| milliseconds(Some(round.p99));
        writeln!(
            out,
            "{program}:\n\n\
             - With {FLOOD} requests waiting at once, it answered {} a second, half of them within {} \
             and 99 in 100 within {}. It refused {refused}. `/health/live` {}.\n\
             - A light load took {} at the median before that, and {} right after.\n\
             - While {SIGN_INS} connections signed in as fast as they could, others read an order in {} \
             at the median, 99 in 100 within {}. It refused {sign_ins_refused} sign-ins.\n\
             - The most memory that it held: {}.\n",
            count(answers.a_second),
            median(answers),
            p99(answers),
            alive.map_or_else(
                || "did not answer in time".to_owned(),
                |alive| format!(
                    "answered within {} all the while",
                    milliseconds(Some(alive))
                )
            ),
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

/// How often each kind of request was measured.
fn rounds(results: &[Results]) -> usize {
    let first = results.first().and_then(|results| results.rounds.first());
    first.map_or(0, Vec::len)
}

/// What tells the columns of one build from the other's: nothing if there is
/// one.
fn headers(results: &[Results]) -> impl Iterator<Item = &'static str> {
    let names: &[_] = match results {
        [_] => &[""],
        _ => &[", this", ", that"],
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
    use crate::run::Step;

    /// Rounds that answered so many requests a second, for so many
    /// microseconds of CPU each.
    fn rounds(of: &[(f64, u64)]) -> Vec<Round> {
        of.iter()
            .map(|(a_second, cpu)| Round {
                a_second: *a_second,
                median: Duration::ZERO,
                p99: Duration::ZERO,
                quick: 1.0,
                cpu: Some(Duration::from_micros(*cpu)),
            })
            .collect()
    }

    #[test]
    fn a_build_is_worse_when_all_its_rounds_are_and_by_enough() {
        let those = rounds(&[(1000.0, 500), (1010.0, 505), (990.0, 495)]);
        let worse = |by: &str| Verdict::Worse(by.to_owned());
        let better = |by: &str| Verdict::Better(by.to_owned());
        for (these, verdict) in [
            (
                vec![(800.0, 500), (810.0, 500), (790.0, 500)],
                worse("20% slower"),
            ),
            (
                vec![(1000.0, 600), (1000.0, 610), (1000.0, 590)],
                worse("20% more CPU"),
            ),
            (
                vec![(1250.0, 500), (1260.0, 500), (1240.0, 500)],
                better("25% faster"),
            ),
            (
                vec![(1000.0, 400), (1000.0, 410), (1000.0, 390)],
                better("20% less CPU"),
            ),
            // As when a change moves work into Postgres.
            (
                vec![(800.0, 400), (810.0, 400), (790.0, 400)],
                worse("20% slower"),
            ),
            (
                vec![(1250.0, 600), (1260.0, 600), (1240.0, 600)],
                worse("20% more CPU"),
            ),
            // No more than noise; a round that says otherwise; too few.
            (
                vec![(950.0, 500), (955.0, 500), (945.0, 500)],
                Verdict::Alike,
            ),
            (
                vec![(800.0, 500), (1000.0, 500), (790.0, 500)],
                Verdict::Alike,
            ),
            (vec![(500.0, 900), (500.0, 900)], Verdict::TooFewRounds),
        ] {
            assert_eq!(compare(&rounds(&these), &those), verdict, "{these:?}");
        }
    }

    /// The results of a server that answered `a_second`, and kept up with what
    /// came in until it was more than that.
    fn results(a_second: f64, rounds_of_each: usize, faults: &[&str]) -> Results {
        let round = |p99, quick| Round {
            p99: Duration::from_millis(p99),
            quick,
            ..rounds(&[(a_second, 500)])[0]
        };
        Results {
            rounds: vec![vec![round(20, 1.0); rounds_of_each]; LOADS.len()],
            steps: [
                (500.0, 5, 1.0, 0),
                (1000.0, 9, 0.995, 0),
                // What it does answer is quick, and it refuses some.
                (2000.0, 90, 0.9, 7),
                (2500.0, 800, 0.1, 0),
                (3000.0, 80, 1.0, 0),
            ]
            .map(|(came, p99, quick, refused)| Step {
                came,
                answers: round(p99, quick),
                refused,
            })
            .to_vec(),
            faults: faults.iter().map(|fault| (*fault).to_owned()).collect(),
            ..Results::default()
        }
    }

    fn report(results: &[Results]) -> String {
        let about = About {
            programs: ["bento 2", "bento 1"][..results.len()]
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            when: "2027-01-01 00:00Z".to_owned(),
            machine: "a small machine".to_owned(),
        };
        let mut text = String::new();
        write(&about, results, &mut text).unwrap();
        text
    }

    #[test]
    fn a_report_says_what_was_measured_where_and_how_it_compares() {
        let slow = results(800.0, 5, &[]);
        let quick = results(1000.0, 5, &[]);

        let alone = report(&[quick]);
        let beside = report(&[slow, results(1000.0, 5, &[])]);

        assert!(alone.starts_with("# Load test of bento 2\n"));
        assert!(alone.contains("2027-01-01 00:00Z, on a small machine."));
        assert!(alone.contains("Every answer was right"));
        assert!(alone.contains("The middle of 5 rounds."));
        // More came in than it answers, at 2,000 a second. That 3,000 look
        // better again is chance.
        assert!(alone.contains("\n99 in 100 were answered within 100 ms up to 1,000 requests"));
        assert!(alone.contains("\n| 2,000 | 1,000, 7 refused | "));
        assert!(alone.contains("\n| 2,500 | 1,000 | "));
        assert!(!alone.contains("Verdict"));
        assert!(beside.starts_with("# Load test of bento 2, beside bento 1\n"));
        assert!(beside.contains("\nThat: 99 in 100 were answered within 100 ms up to 1,000"));
        assert_eq!(beside.matches("**20% slower** |").count(), LOADS.len());
    }

    #[test]
    fn a_report_begins_with_what_went_wrong() {
        let wrong = results(1000.0, 5, &["it lost an order"]);

        let report = report(&[results(1000.0, 5, &[]), wrong]);

        let (begins, _) = report.split_once("## What it handles").unwrap();
        assert!(begins.contains("**Went wrong:**\n\n- bento 1: it lost an order\n"));
        assert!(!begins.contains("Every answer was right"));
    }

    /// One short round of each says nothing of how the two compare.
    #[test]
    fn a_report_of_a_quick_look_says_that_it_is_one() {
        let report = report(&[results(100.0, 1, &[]), results(1000.0, 1, &[])]);

        assert!(report.contains("its numbers say little"));
        assert!(!report.contains("The middle of"));
        assert_eq!(report.matches("too few rounds to say").count(), LOADS.len());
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
