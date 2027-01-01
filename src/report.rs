//! The evidence record and its summary on screen.

use crate::laws::Law;
use crate::model::{Binding, NotRead};
use crate::plan::{Check, Gap, GapKind, Plan};
use crate::run::{Finding, Outcome};
use crate::scan::source_files;
use anyhow::Result;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Serialize)]
pub struct Report {
    pub pruv: &'static str,
    /// Seconds since 1970.
    pub made_at: u64,
    pub claim: &'static str,
    pub source_sha256: String,
    pub binding_sha256: String,
    pub base_url: Option<String>,
    pub totals: Totals,
    pub coverage: Coverage,
    pub laws: Vec<LawResult>,
    /// Facts the scan could not settle.
    pub open_questions: Vec<String>,
}

#[derive(Default, Serialize)]
pub struct Totals {
    pub violated: usize,
    pub inconclusive: usize,
    pub held: usize,
    pub needs_binding: usize,
    pub not_evaluated: usize,
    pub not_applicable: usize,
}

#[derive(Serialize)]
pub struct Coverage {
    pub routes_found: usize,
    /// Routes that some check made its subject and settled.
    pub routes_exercised: usize,
    pub routes_not_exercised: Vec<String>,
    /// Routes in the source that the binding does not list.
    pub routes_missing_from_binding: Vec<String>,
    /// Ways into the app that the scan saw and pruv cannot check, such as Livewire pages.
    pub not_read: Vec<NotRead>,
}

#[derive(Serialize)]
pub struct LawResult {
    pub id: String,
    pub version: u32,
    pub title: String,
    pub statement: String,
    pub maps_to: std::collections::BTreeMap<String, Vec<String>>,
    pub does_not_show: Vec<String>,
    pub checks: Vec<CheckResult>,
    pub gaps: Vec<Gap>,
}

#[derive(Serialize)]
pub struct CheckResult {
    pub check: String,
    pub route: String,
    pub outcome: Outcome,
    pub evidence: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Where the source looks wrong. Given only when the check did not hold.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub leads: Vec<String>,
    pub ms: u64,
    pub trace: Vec<serde_json::Value>,
}

const CLAIM: &str = "Each check sent the requests listed in its trace to the running code. `held` means those requests showed no violation. It is not a proof, and it says nothing about routes, inputs or interleavings that were not tried.";

pub fn build(
    root: &Path,
    binding: &Binding,
    current: &Binding,
    laws: &[Law],
    plan: &Plan,
    findings: &[Finding],
    base_url: Option<String>,
) -> Result<Report> {
    let mut totals = Totals::default();
    let mut settled: BTreeSet<String> = BTreeSet::new();
    let mut results = vec![];
    for law in laws {
        let mut checks: Vec<CheckResult> =
            plan.checks.iter().filter(|c| c.law == law.id).map(|c| result(c, findings)).collect();
        checks.sort_by_key(|c| c.outcome as u8);
        for c in &checks {
            match c.outcome {
                Outcome::Violated => totals.violated += 1,
                Outcome::Inconclusive => totals.inconclusive += 1,
                Outcome::Held => totals.held += 1,
            }
            if c.outcome != Outcome::Inconclusive {
                settled.insert(c.route.split(" (").next().unwrap_or("").to_string());
            }
        }
        let gaps: Vec<Gap> = plan.gaps.iter().filter(|g| g.law == law.id).cloned().collect();
        for g in &gaps {
            match g.outcome {
                GapKind::NotApplicable => totals.not_applicable += 1,
                GapKind::NeedsBinding => totals.needs_binding += 1,
                GapKind::NotEvaluated => totals.not_evaluated += 1,
            }
        }
        results.push(LawResult {
            id: law.id.clone(),
            version: law.version,
            title: law.title.clone(),
            statement: law.statement.clone(),
            maps_to: law.maps_to.clone(),
            does_not_show: law.does_not_show.clone(),
            checks,
            gaps,
        });
    }
    let labels: BTreeSet<String> = binding.routes.iter().map(|r| r.label()).collect();
    Ok(Report {
        pruv: env!("CARGO_PKG_VERSION"),
        made_at: now()?,
        claim: CLAIM,
        source_sha256: source_digest(root)?,
        binding_sha256: sha256(&serde_json::to_vec(binding)?),
        base_url,
        totals,
        coverage: Coverage {
            routes_found: labels.len(),
            routes_exercised: labels.intersection(&settled).count(),
            routes_not_exercised: labels.difference(&settled).cloned().collect(),
            routes_missing_from_binding: current
                .routes
                .iter()
                .map(|r| r.label())
                .filter(|l| !labels.contains(l))
                .collect(),
            not_read: current.not_read.clone(),
        },
        laws: results,
        open_questions: binding.questions.clone(),
    })
}

fn result(check: &Check, findings: &[Finding]) -> CheckResult {
    let found = findings.iter().find(|f| f.id == check.id);
    let outcome = found.map(|f| f.outcome).unwrap_or(Outcome::Inconclusive);
    CheckResult {
        check: check.name.clone(),
        route: check.route.clone(),
        outcome,
        evidence: "dynamic test",
        reason: found.map(|f| f.reason.clone()).unwrap_or("the test runner did not report this check".into()),
        leads: if outcome == Outcome::Held { vec![] } else { check.leads.clone() },
        ms: found.map(|f| f.ms).unwrap_or(0),
        trace: found.map(|f| f.trace.clone()).unwrap_or_default(),
    }
}

/// One hash over every scanned file, so a report can be tied to a source tree.
pub fn source_digest(root: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    for file in source_files(root) {
        let bytes = std::fs::read(&file)?;
        hash.update(file.strip_prefix(root).unwrap_or(&file).to_string_lossy().as_bytes());
        hash.update([0]);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    Ok(hex(&hash.finalize()))
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Seconds since 1970.
pub fn now() -> Result<u64> {
    Ok(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn print(report: &Report, verbose: bool) {
    for law in &report.laws {
        println!("\n{}  {}", law.id, law.title);
        let held = law.checks.iter().filter(|c| c.outcome == Outcome::Held).count();
        for c in &law.checks {
            let word = match c.outcome {
                Outcome::Violated => "VIOLATED",
                Outcome::Inconclusive => "inconclusive",
                Outcome::Held if verbose => "held",
                Outcome::Held => continue,
            };
            println!("  {word:<13} {:<18} {}", c.check, c.route);
            if c.outcome != Outcome::Held {
                println!("                {}", c.reason);
                for lead in &c.leads {
                    println!("                look at {lead}");
                }
            }
        }
        if !verbose && held > 0 {
            println!("  held          {held} check{}", if held == 1 { "" } else { "s" });
        }
        for g in law.gaps.iter().filter(|g| verbose || g.outcome != GapKind::NotApplicable) {
            let word = match g.outcome {
                GapKind::NotApplicable => "n/a",
                GapKind::NeedsBinding => "needs binding",
                GapKind::NotEvaluated => "not evaluated",
            };
            println!("  {word:<13} {:<18} {}\n                {}", g.check, g.route, g.why);
        }
        if law.checks.is_empty() && law.gaps.iter().all(|g| g.outcome == GapKind::NotApplicable) {
            println!("  nothing in this app for the law to apply to");
        }
    }
    let t = &report.totals;
    println!(
        "\n{} violated, {} held, {} inconclusive, {} need a fact in the binding, {} not evaluated",
        t.violated, t.held, t.inconclusive, t.needs_binding, t.not_evaluated
    );
    let c = &report.coverage;
    println!(
        "{} of {} routes exercised. Not exercised: {}",
        c.routes_exercised,
        c.routes_found,
        if c.routes_not_exercised.is_empty() { "none".into() } else { c.routes_not_exercised.join(", ") }
    );
    if !c.routes_missing_from_binding.is_empty() {
        println!(
            "Not in the binding, so not checked: {}. Run `pruv scan --force` to pick them up.",
            c.routes_missing_from_binding.join(", ")
        );
    }
    if !c.not_read.is_empty() {
        println!(
            "Seen but not covered at all: {} more, such as {} ({}).",
            c.not_read.len(),
            c.not_read[0].route,
            c.not_read[0].kind
        );
    }
    println!("`held` means these requests showed no violation. It is not a proof.");
}
