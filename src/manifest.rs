//! Puts proofs and tests side by side, law by law and route by route.

use crate::lean::Checked;
use crate::model::Binding;
use crate::prove::{Answer, Claim};
use crate::report::{self, Report};
use crate::run::Outcome;
use anyhow::Result;
use serde::Serialize;
use std::path::Path;

/// How well a law on a route is supported, or how it fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Standing {
    /// The running code broke the law.
    Violated,
    /// The model breaks the law when requests overlap. Tests that send one
    /// request at a time cannot see it, and parallel ones can miss it.
    Race,
    /// The model breaks the law, and no test tried.
    Broken,
    /// The model breaks the law and the code does not: the scan missed something.
    Disagrees,
    /// Neither a theorem nor a test that settled it.
    Open,
    /// Tests held. There is no theorem.
    Tested,
    /// There is a theorem. No test compared its facts with the running code.
    Proved,
    /// There is a theorem, and the code did what its facts say.
    ProvedAndTested,
}

#[derive(Serialize)]
pub struct Entry {
    pub law: String,
    pub route: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub part: String,
    pub standing: Standing,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Claim>,
    /// The checks that compared it with the running code, and what they found.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<Test>,
}

#[derive(Clone, Serialize)]
pub struct Test {
    pub check: String,
    pub route: String,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Default, Serialize)]
pub struct Totals {
    /// Laws on routes: everything below, added up.
    pub applicable: usize,
    pub with_a_theorem: usize,
    pub proved_and_tested: usize,
    pub proved: usize,
    pub tested: usize,
    pub open: usize,
    pub disagrees: usize,
    pub broken: usize,
    pub race: usize,
    pub violated: usize,
}

#[derive(Serialize)]
pub struct Manifest {
    pub pruv: &'static str,
    pub made_at: u64,
    pub claim: &'static str,
    /// What every theorem takes for granted.
    pub assumes: [&'static str; 4],
    pub source_sha256: String,
    pub binding_sha256: String,
    pub proofs: Checked,
    /// Whether the code was run.
    pub tested: bool,
    pub totals: Totals,
    pub entries: Vec<Entry>,
    /// Ways into the app that neither the model nor the tests cover.
    pub not_covered: Vec<String>,
}

const CLAIM: &str = "`proved` is about a model of the app. Lean checked that the law follows from the facts listed with it, for any number of requests in any order. Those facts were read from the source. Only the tests compare them with the running code, and only for the requests they send.";

const ASSUMES: [&str; 4] = [
    "One database statement takes effect at once.",
    "A record never moves to another tenant or owner.",
    "Where a fact says that a row is locked or a column is unique, the database enforces it.",
    "Code the scan did not read may change any record at any time, within the three lines above.",
];

pub fn build(
    root: &Path,
    binding: &Binding,
    claims: Vec<Claim>,
    proofs: Checked,
    report: Option<&Report>,
) -> Result<Manifest> {
    let mut entries: Vec<Entry> = claims
        .into_iter()
        .map(|claim| {
            let tests = report
                .map(|r| {
                    tests(r, |law, route| {
                        claim.law == law && split(route) == (claim.route.as_str(), claim.part.as_str())
                    })
                })
                .unwrap_or_default();
            Entry {
                law: claim.law.clone(),
                route: claim.route.clone(),
                part: claim.part.clone(),
                standing: weigh(Some(claim.answer), &tests),
                model: Some(claim),
                tests,
            }
        })
        .collect();
    // Checks that no theorem speaks about still count, as tests.
    for law in report.map(|r| r.laws.as_slice()).unwrap_or_default() {
        for check in &law.checks {
            let known =
                |e: &Entry| e.law == law.id && e.tests.iter().any(|t| t.route == check.route && t.check == check.check);
            if entries.iter().any(known) {
                continue;
            }
            let (route, part) = split(&check.route);
            let tests = tests(report.unwrap(), |l, r| l == law.id && r == check.route);
            entries.push(Entry {
                law: law.id.clone(),
                route: route.into(),
                part: part.into(),
                standing: weigh(None, &tests),
                model: None,
                tests,
            });
        }
    }
    let count = |s: Standing| entries.iter().filter(|e| e.standing == s).count();
    let totals = Totals {
        applicable: entries.len(),
        with_a_theorem: entries.iter().filter(|e| e.model.as_ref().is_some_and(|m| m.theorem.is_some())).count(),
        proved_and_tested: count(Standing::ProvedAndTested),
        proved: count(Standing::Proved),
        tested: count(Standing::Tested),
        open: count(Standing::Open),
        disagrees: count(Standing::Disagrees),
        broken: count(Standing::Broken),
        race: count(Standing::Race),
        violated: count(Standing::Violated),
    };
    Ok(Manifest {
        pruv: env!("CARGO_PKG_VERSION"),
        made_at: report::now()?,
        claim: CLAIM,
        assumes: ASSUMES,
        source_sha256: report::source_digest(root)?,
        binding_sha256: report::sha256(&serde_json::to_vec(binding)?),
        proofs,
        tested: report.is_some(),
        totals,
        entries,
        not_covered: binding.not_read.iter().map(|n| format!("{} ({})", n.route, n.kind)).collect(),
    })
}

/// Splits `POST /invoices (project_id)` into the route and its part. The state in
/// `POST /orders/{id}/void (on done Order)` is no part: a theorem covers them all.
fn split(route: &str) -> (&str, &str) {
    match route.split_once(" (") {
        Some((base, detail)) if detail.starts_with("on ") => (base, ""),
        Some((base, _)) => (base, &route[base.len() + 1..]),
        None => (route, ""),
    }
}

fn tests(report: &Report, wanted: impl Fn(&str, &str) -> bool) -> Vec<Test> {
    report
        .laws
        .iter()
        .flat_map(|l| l.checks.iter().filter(|c| wanted(&l.id, &c.route)))
        .map(|c| Test { check: c.check.clone(), route: c.route.clone(), outcome: c.outcome, reason: c.reason.clone() })
        .collect()
}

/// A test that fails outweighs any theorem: the theorem was about wrong facts.
fn weigh(answer: Option<Answer>, tests: &[Test]) -> Standing {
    let any = |o: Outcome| tests.iter().any(|t| t.outcome == o);
    let held = any(Outcome::Held) && !any(Outcome::Inconclusive);
    match answer {
        _ if any(Outcome::Violated) => Standing::Violated,
        Some(Answer::Races) => Standing::Race,
        Some(Answer::Breaks) if held => Standing::Disagrees,
        Some(Answer::Breaks) => Standing::Broken,
        Some(Answer::Holds) if held => Standing::ProvedAndTested,
        Some(Answer::Holds) => Standing::Proved,
        Some(Answer::Open) | None if held => Standing::Tested,
        Some(Answer::Open) | None => Standing::Open,
    }
}

impl Manifest {
    /// 1: a law is broken, in the model or in the code. 3: something is unsettled. 0: neither.
    pub fn exit_code(&self) -> u8 {
        let t = &self.totals;
        match (t.violated + t.race + t.broken, t.open + t.disagrees) {
            (0, 0) => 0,
            (0, _) => 3,
            _ => 1,
        }
    }
}

pub fn print(manifest: &Manifest, titles: &[(String, String)], verbose: bool) {
    for (law, title) in titles {
        let mut entries: Vec<&Entry> = manifest.entries.iter().filter(|e| e.law == *law).collect();
        if entries.is_empty() {
            continue;
        }
        entries.sort_by_key(|e| e.standing);
        println!("\n{law}  {title}");
        for e in &entries {
            let (word, good) = word(e.standing);
            if good && !verbose {
                continue;
            }
            println!("  {word:<16} {}{}{}", e.route, if e.part.is_empty() { "" } else { " " }, e.part);
            explain(e, manifest.tested);
        }
        for standing in [Standing::ProvedAndTested, Standing::Proved, Standing::Tested] {
            let n = entries.iter().filter(|e| e.standing == standing).count();
            if n > 0 && !verbose {
                println!("  {:<16} {n} route{}", word(standing).0, if n == 1 { "" } else { "s" });
            }
        }
    }
    let t = &manifest.totals;
    println!(
        "\n{} laws on routes, {} of them with a theorem that Lean checked ({}):",
        t.applicable,
        t.with_a_theorem,
        short(&manifest.proofs.lean)
    );
    let counts = [
        (t.violated, "violated"),
        (t.race, "open to a race"),
        (t.broken, "broken in the model"),
        (t.disagrees, "where model and code disagree"),
        (t.proved_and_tested, "proved and tested"),
        (t.proved, if manifest.tested { "proved, not tested" } else { "proved" }),
        (t.tested, "only tested"),
        (t.open, "open"),
    ];
    let said: Vec<String> = counts.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
    println!("{}.", said.join(", "));
    if !manifest.not_covered.is_empty() {
        println!("Not covered at all: {} more ways in, see `not_covered`.", manifest.not_covered.len());
    }
    match manifest.tested {
        true => println!("`proved` is about what pruv read in the source. The tests tried it on the running code."),
        false => {
            println!("`proved` is about what pruv read in the source. `pruv verify` also tries it on the running code.")
        }
    }
}

/// `Lean (version 4.37.1, arm64-apple-darwin, ...)` to `Lean 4.37.1`.
fn short(version: &str) -> String {
    let number = version.split("version ").nth(1).and_then(|v| v.split([',', ')']).next()).unwrap_or(version);
    format!("Lean {number}")
}

fn word(standing: Standing) -> (&'static str, bool) {
    match standing {
        Standing::Violated => ("VIOLATED", false),
        Standing::Race => ("RACE", false),
        Standing::Broken => ("BROKEN", false),
        Standing::Disagrees => ("disagrees", false),
        Standing::Open => ("open", false),
        Standing::Tested => ("tested", true),
        Standing::Proved => ("proved", true),
        Standing::ProvedAndTested => ("proved, tested", true),
    }
}

fn explain(e: &Entry, tested: bool) {
    let say = |text: &str| println!("                   {text}");
    for test in e.tests.iter().filter(|t| t.outcome != Outcome::Held) {
        say(&format!("{}: {}", test.check, test.reason));
    }
    let Some(model) = &e.model else { return };
    let because = || model.because.iter().for_each(|b| say(b));
    match (e.standing, model.answer) {
        (Standing::Violated, Answer::Holds) => {
            say("The theorem says it cannot happen, so the code does not do what the scan read:");
            because();
        }
        (Standing::Disagrees, _) => {
            because();
            say("The model breaks here, but the code did not. The scan missed what stops it. Correct the binding.");
        }
        (Standing::Race, _) => {
            because();
            for (i, step) in model.run.iter().enumerate() {
                say(&format!("{}. {step}", i + 1));
            }
            if tested && e.tests.iter().any(|t| t.outcome == Outcome::Held) {
                let parallel = e.tests.iter().any(|t| t.check.starts_with("concurrent"));
                say(match parallel {
                    true => "The tests sent parallel requests and did not hit it.",
                    false => "The tests held: they send one request at a time.",
                });
            }
        }
        (Standing::Violated | Standing::Broken, _) => {
            because();
            model.run.iter().for_each(|s| say(s));
        }
        _ => because(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(outcomes: &[Outcome]) -> Vec<Test> {
        let test =
            |o: &Outcome| Test { check: String::new(), route: String::new(), outcome: *o, reason: String::new() };
        outcomes.iter().map(test).collect()
    }

    #[test]
    fn the_running_code_has_the_last_word() {
        use Answer::*;
        use Outcome::*;
        let of = |answer, outcomes: &[Outcome]| weigh(answer, &found(outcomes));
        assert_eq!(of(Some(Holds), &[Held, Held]), Standing::ProvedAndTested);
        assert_eq!(of(Some(Holds), &[]), Standing::Proved);
        assert_eq!(of(Some(Holds), &[Held, Violated]), Standing::Violated, "a theorem about wrong facts");
        assert_eq!(of(Some(Holds), &[Held, Inconclusive]), Standing::Proved, "not everything was tried");
        assert_eq!(of(Some(Breaks), &[Held]), Standing::Disagrees);
        assert_eq!(of(Some(Breaks), &[]), Standing::Broken);
        assert_eq!(of(Some(Races), &[Held, Held]), Standing::Race, "tests that hold do not clear a race");
        assert_eq!(of(Some(Open), &[Held]), Standing::Tested);
        assert_eq!(of(Some(Open), &[Inconclusive]), Standing::Open);
        assert_eq!(of(None, &[Held]), Standing::Tested);
    }

    #[test]
    fn a_check_belongs_to_the_part_it_tries() {
        assert_eq!(split("POST /a/{b}/void (on done Order)"), ("POST /a/{b}/void", ""));
        assert_eq!(split("POST /invoices (project_id)"), ("POST /invoices", "(project_id)"));
        assert_eq!(split("GET /a"), ("GET /a", ""));
    }
}
