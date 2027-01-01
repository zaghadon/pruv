//! Turns laws and a binding into theorems about a model of the app, and writes
//! them as a Lean file.
//!
//! What is decided here is only which theorem to ask for. Whether it holds is
//! decided by Lean, which checks every one of them, the counterexamples too. A
//! mistake in this file can make Lean refuse a theorem, or ask for one about the
//! wrong facts. It cannot make a false one pass.

use crate::laws::{IDEMPOTENT, OWNER, TENANT, TRANSITIONS};
use crate::model::*;
use crate::plan::reads_key;
use crate::scan::names::snake;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

/// What the model says about one law on one route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    /// The law follows from the facts, for any requests in any order.
    Holds,
    /// Requests sent one after the other break it.
    Breaks,
    /// Requests that overlap break it.
    Races,
    /// A fact is missing, so there is no theorem either way.
    Open,
}

#[derive(Clone, Debug, Serialize)]
pub struct Claim {
    pub law: String,
    pub route: String,
    /// Which part of the request it is about, when the route has several.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub part: String,
    pub resource: String,
    pub answer: Answer,
    /// The theorem's full name in the Lean file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theorem: Option<String>,
    /// The facts it follows from, or what is missing.
    pub because: Vec<String>,
    /// A run that breaks the law.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
}

pub struct Theory {
    pub claims: Vec<Claim>,
    pub lean: String,
    /// Every theorem in the file, including the ones that show a route can be used at all.
    pub theorems: Vec<String>,
}

/// What the scan knows about one guard.
enum Guarded {
    Yes(String),
    No(String),
    Unknown(String),
}

/// One way a route reaches records of a resource.
struct Reach<'b> {
    route: &'b Route,
    name: String,
    part: String,
    tenant: Option<Guarded>,
    owner: Option<Guarded>,
    /// The states it may write.
    moves: Vec<String>,
    /// The states it goes on with. `None`: any.
    accepts: Option<Vec<String>>,
    timing: Option<(Timing, String)>,
    /// Another column it asks for together with the state.
    beside: Option<String>,
    /// Its effect on the status is not known.
    unclear: bool,
}

impl Reach<'_> {
    fn atomic(&self) -> bool {
        matches!(self.timing, Some((Timing::InWrite | Timing::Locked | Timing::Vouched, _)))
    }
    fn takes(&self, state: &str) -> bool {
        self.accepts.as_ref().is_none_or(|a| a.iter().any(|s| s == state))
    }
    fn is_known(&self) -> bool {
        !self.unclear && !matches!(self.timing, Some((Timing::Unclear | Timing::OfAnother(_), _)))
    }
    /// The steps of one request from its check to its write.
    fn check(&self, request: usize) -> Option<String> {
        (!self.atomic()).then(|| format!(".check {request}"))
    }
}

pub fn prove(binding: &Binding) -> Theory {
    let mut theory = Theory { claims: vec![], lean: head(), theorems: vec![] };
    let mut names = HashSet::new();
    for resource in &binding.resources {
        let reaches = reaches(binding, resource, &mut names);
        if reaches.iter().any(|r| r.tenant.is_some() || r.owner.is_some() || !r.moves.is_empty() || r.unclear) {
            records(&mut theory, resource, &reaches);
        }
    }
    creations(&mut theory, binding, &mut names);
    theory.lean.push_str("\nend App\n\n-- What each theorem rests on, down to Lean's own axioms.\n");
    for name in &theory.theorems {
        let _ = writeln!(theory.lean, "#print axioms {name}");
    }
    let order = [TENANT, OWNER, IDEMPOTENT, TRANSITIONS];
    theory.claims.sort_by_key(|c| order.iter().position(|l| *l == c.law));
    theory
}

// ------------------------------------------------------------------ facts

/// Routes only for roles that may act on everyone's records have nothing to keep apart.
fn is_for_staff(b: &Binding, route: &Route) -> bool {
    let high = |r: &String| b.principal.as_ref().is_some_and(|p| p.privileged_roles.contains(r));
    b.users_are_tenants() && !route.roles.is_empty() && route.roles.iter().all(high)
}

fn reaches<'b>(b: &'b Binding, resource: &Resource, names: &mut HashSet<String>) -> Vec<Reach<'b>> {
    let mut found = vec![];
    let owned = b.tenant.is_some() && b.is_tenant_owned(&resource.name);
    for route in &b.routes {
        let target = route.params.last().and_then(|p| p.resource.as_deref());
        let isolates = owned && route.signed_in && !is_for_staff(b, route);
        let lists = route.method == "GET"
            && route.params.is_empty()
            && route.reads.contains(&resource.name)
            && listed(route, &b.routes, &b.resources).is_some_and(|r| r.name == resource.name);
        let moves: Vec<String> =
            route.writes_status.iter().filter(|w| w.resource == resource.name).map(|w| w.state.clone()).collect();
        let by_path = target == Some(&resource.name);
        let changes = route.updates.contains(&resource.name);
        if by_path || lists || !moves.is_empty() {
            let check = route.status_checks.iter().find(|c| c.resource == resource.name);
            let writes = is_write(route) && route.is_detail();
            let mut reach = Reach {
                route,
                name: unique(names, &route.label()),
                part: String::new(),
                tenant: (isolates && (by_path || lists)).then(|| tenant_guard(b, route, resource)),
                owner: (by_path && writes).then(|| owner_guard(b, route, resource)).flatten(),
                accepts: check.filter(|c| !c.accepts.is_empty()).map(|c| c.accepts.clone()),
                timing: check.map(|c| (c.how.clone(), c.at.clone())),
                beside: check.and_then(|c| c.beside.clone()),
                unclear: route.status_unclear && changes && resource.status.is_some(),
                moves,
            };
            if let (Some(reason), Some(status)) = (route.vouch.get(&Guarantee::Status), &resource.status) {
                let before = reach.accepts.take().unwrap_or(status.states.clone());
                reach.accepts = Some(before.into_iter().filter(|s| !status.final_states.contains(s)).collect());
                reach.timing = Some((Timing::Vouched, reason.clone()));
                if std::mem::take(&mut reach.unclear) {
                    reach.moves.clone_from(&status.states);
                }
            }
            found.push(reach);
        }
        // `POST /invoices { project_id }` reaches a project through the body.
        let refers = route.body.iter().filter(|f| f.references.as_deref() == Some(&resource.name));
        for field in refers.filter(|_| isolates && route.params.is_empty() && route.method != "GET") {
            found.push(Reach {
                route,
                name: unique(names, &format!("{} {}", route.label(), field.name)),
                part: format!("({})", field.name),
                tenant: Some(tenant_guard(b, route, resource)),
                owner: None,
                moves: vec![],
                accepts: None,
                timing: None,
                beside: None,
                unclear: false,
            });
        }
    }
    found
}

fn is_write(route: &Route) -> bool {
    matches!(route.method.as_str(), "PATCH" | "PUT" | "DELETE")
}

/// Whether every lookup of this resource in the route is limited to the caller's tenant.
fn tenant_guard(b: &Binding, route: &Route, resource: &Resource) -> Guarded {
    let name = &resource.name;
    if let Some(reason) = route.vouch.get(&Guarantee::Tenant) {
        return Guarded::Yes(vouched(reason));
    }
    if let Some(field) = resource.tenant_key.as_ref().and_then(|key| changed_by(b, name, key)) {
        return Guarded::Unknown(format!(
            "{field} can give a {name} to another tenant, which the model does not allow"
        ));
    }
    let at = |q: &Query| format!("{}:{}", q.file, q.line);
    let key = resource.tenant_key.as_deref().unwrap_or("the tenant key");
    let open = route.queries.iter().find(|q| q.resource == *name && q.names_tenant == Some(false));
    // Where each user is their own tenant, a comparison of the owner does it. One
    // that is part of another query says nothing about this lookup.
    let compared = route.owner_checks.iter().find(|c| {
        b.users_are_tenants() && c.firm && c.resource == *name && resource.tenant_key.as_ref() == Some(&c.key) && {
            open.is_none() || !route.queries.iter().any(|q| at(q) == c.at)
        }
    });
    if let Some(check) = compared {
        return Guarded::Yes(format!("turns away everyone but the {name}'s own user ({})", check.at));
    }
    if let Some(check) = route.tenant_checks.iter().find(|c| c.resource == *name) {
        let own = format!("turns away users with another `{}` than the {name}'s ({})", check.key, check.at);
        return Guarded::Yes(own);
    }
    if let (Some(query), true) = (open, route.params.len() > 1) {
        return Guarded::Unknown(format!(
            "looks up {name} without `{key}`, and the scan cannot tell whether the other parameters limit it ({})",
            at(query)
        ));
    }
    if let (Some(_), Some(rule)) = (open, &route.unread_guard) {
        return Guarded::Unknown(format!("asks {rule}, whose rule the scan could not read"));
    }
    if let Some(query) = open {
        return Guarded::No(format!("looks up {name} without `{key}` ({})", at(query)));
    }
    let mut lookups = route.queries.iter().filter(|q| q.resource == *name && q.names_tenant.is_some());
    if let Some(query) = lookups.clone().find(|q| !q.limited) {
        return Guarded::Unknown(format!(
            "looks up {name} by `{key}`, but the scan cannot trace the value to the signed-in user, or a row can get around it ({})",
            at(query)
        ));
    }
    if let Some(query) = lookups.next() {
        return Guarded::Yes(format!("looks up {name} by the user's own `{key}` ({})", at(query)));
    }
    Guarded::Unknown(match route.queries.iter().find(|q| q.resource == *name) {
        Some(query) => format!("nothing shows whether the lookup of {name} is limited to the tenant ({})", at(query)),
        None => format!("nothing shows where {name} is looked up ({}:{})", route.file, route.line),
    })
}

/// Nothing where the law has nothing to say.
fn owner_guard(b: &Binding, route: &Route, resource: &Resource) -> Option<Guarded> {
    let owner = resource.ownership.as_ref().filter(|o| o.restricts_changes)?;
    if b.users_are_tenants() && resource.tenant_key.as_ref() == Some(&owner.key) {
        return None;
    }
    let name = &resource.name;
    if let Some(reason) = route.vouch.get(&Guarantee::Owner) {
        return Some(Guarded::Yes(vouched(reason)));
    }
    if let Some(field) = changed_by(b, name, &owner.key) {
        return Some(Guarded::Unknown(format!(
            "{field} can give a {name} to another owner, which the model does not allow"
        )));
    }
    let check = route.owner_checks.iter().find(|c| c.resource == *name && c.key == owner.key);
    Some(match check {
        Some(check) if !check.firm => Guarded::Unknown(format!(
            "compares `{}` with the user, but the scan cannot tell that everyone else is turned away ({})",
            owner.key, check.at
        )),
        Some(check) => Guarded::Yes(format!("turns away others by `{}` ({})", owner.key, check.at)),
        None if route.unread_guard.is_some() => Guarded::Unknown(format!(
            "asks {}, whose rule the scan could not read",
            route.unread_guard.as_deref().unwrap_or("")
        )),
        None if owner.evidence.is_empty() => {
            Guarded::Unknown(format!("nothing shows where `{}` of {name} is compared with the user", owner.key))
        }
        None => Guarded::No(format!(
            "changes a {name} without comparing `{}` with the user ({}:{})",
            owner.key, route.file, route.line
        )),
    })
}

/// A fact that stands on a person's word. It has to read as one everywhere.
fn vouched(reason: &str) -> String {
    format!("vouched for in the binding, not seen by the scan: {reason}")
}

/// A route whose request can change this column.
fn changed_by(b: &Binding, resource: &str, column: &str) -> Option<String> {
    let changes = |r: &&Route| {
        r.updates.iter().any(|u| u == resource)
            && !r.creates.iter().any(|c| c == resource)
            && r.body.iter().any(|f| snake(&f.name) == column)
    };
    b.routes.iter().find(changes).map(|r| r.label())
}

// ------------------------------------------------------------------ records

const OWNER_OF_ROW: &str = "owner";
const OUTSIDER: &str = "outsider";
const COLLEAGUE: &str = "colleague";

fn head() -> String {
    format!(
        "/-\nGenerated by pruv {} from the source and pruv.json. Change those, not this file.\n\nEach `Route` below states what the scan found in the source. Each theorem says\nwhat follows from that. Lean checks that it does follow. That the source really\ndoes what the facts say is not proved here: `pruv verify` tests it.\n-/\nimport Pruv\n\nnamespace App\n\n/-- Owns record 0. -/\ndef owner : Pruv.Records.User := {{ id := 0, tenant := 0, privileged := false }}\n/-- As powerful as can be, in another tenant. -/\ndef outsider : Pruv.Records.User := {{ id := 1, tenant := 1, privileged := true }}\n/-- In the same tenant, with no claim to record 0. -/\ndef colleague : Pruv.Records.User := {{ id := 1, tenant := 0, privileged := false }}\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn records(theory: &mut Theory, resource: &Resource, reaches: &[Reach]) {
    let space = ident(&resource.name);
    let empty = vec![];
    let (states, finals, field) = match &resource.status {
        Some(s) => (&s.states, &s.final_states, s.field.as_str()),
        None => (&empty, &empty, ""),
    };
    let mut taken = HashSet::new();
    let state_names: BTreeMap<&str, String> =
        states.iter().map(|s| (s.as_str(), unique(&mut taken, &format!("is {s}")))).collect();
    let state = |s: &str| state_names.get(s).cloned().unwrap_or("0".into());
    let list = |of: &[String]| format!("[{}]", of.iter().map(|s| state(s)).collect::<Vec<_>>().join(", "));
    let quoted = |of: &[String]| of.iter().map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", ");

    let out = &mut theory.lean;
    let _ = write!(
        out,
        "\n/-! ## {} ({}) -/\n\nnamespace {space}\nopen Pruv.Records\n",
        note(&resource.name),
        note(&resource.at)
    );
    if !states.is_empty() {
        let _ = writeln!(out, "\n-- The values of `{}`.", note(field));
        for (i, s) in states.iter().enumerate() {
            let _ = writeln!(out, "abbrev {} : State := {i}", state(s));
        }
        let _ = writeln!(out, "\n/-- No way out of these. -/\ndef final : List State := {}", list(finals));
    }
    for (id, r) in reaches.iter().enumerate() {
        let mut facts = vec![];
        for (guard, unknown) in [(&r.tenant, "tenants"), (&r.owner, "owners")] {
            match guard {
                Some(Guarded::Yes(text) | Guarded::No(text)) => facts.push(text.clone()),
                Some(Guarded::Unknown(text)) => facts.push(format!("{text}, so it counts as open to all {unknown}")),
                None => {}
            }
        }
        facts.extend(status_fact(r, field, &quoted));
        let _ = write!(out, "\n/-- `{}`{}\n", note(&r.route.label()), if r.part.is_empty() { "" } else { " " });
        if !r.part.is_empty() {
            let _ = writeln!(out, "by its field {}", note(&r.part));
        }
        for fact in facts {
            let _ = writeln!(out, "- {}", note(&fact));
        }
        let yes = |g: &Option<Guarded>| matches!(g, Some(Guarded::Yes(_)));
        let accepts = r.accepts.as_ref().map(|a| format!("some {}", list(a))).unwrap_or("none".into());
        let _ = writeln!(
            out,
            "-/\ndef {} : Route where\n  id := {id}\n  sameTenant := {}\n  ownerOnly := {}\n  accepts := {accepts}\n  moves := {}\n  atomic := {}",
            r.name,
            yes(&r.tenant),
            yes(&r.owner),
            list(&r.moves),
            r.atomic()
        );
    }
    let all: Vec<&str> = reaches.iter().map(|r| r.name.as_str()).collect();
    let _ = writeln!(
        out,
        "\n/-- Every route above that reaches a {}. -/\ndef routes : List Route :=\n  [{}]",
        note(&resource.name),
        all.join(",\n   ")
    );

    let mut claims = vec![];
    for r in reaches {
        let from =
            r.accepts.as_ref().and_then(|a| a.first()).or(states.first()).map(|s| state(s)).unwrap_or("0".into());
        let solo = |user: &str, to: &str| -> Vec<String> {
            let mut steps = vec![format!(".arrive {} {user} 0", r.name)];
            steps.extend(r.check(0));
            steps.push(format!(".act 0 {to}"));
            steps
        };
        let mut add = |law: &str, suffix: &str, statement: &str, proof: String| {
            let _ = writeln!(theory.lean, "\ntheorem {}_{suffix} : {statement} :=\n  {proof}", r.name);
            let full = format!("App.{space}.{}_{suffix}", r.name);
            theory.theorems.push(full.clone());
            (!law.is_empty()).then_some(full)
        };
        let row = |s: &str| format!("[⟨0, 0, {s}⟩]");
        let play = |s: &str, steps: &[String]| format!("{} [{}] (by decide)", row(s), steps.join(", "));
        add(
            "",
            "serves",
            &format!("Serves routes {}", r.name),
            format!("serves {}", play(&from, &solo(OWNER_OF_ROW, &from))),
        );

        let claim = |law: &str, answer, theorem, because: Vec<String>, run: Vec<String>| Claim {
            law: law.into(),
            route: r.route.label(),
            part: r.part.clone(),
            resource: resource.name.clone(),
            answer,
            theorem,
            because,
            run,
        };
        let who = [
            (TENANT, "tenant", "sameTenant", "isolates", OUTSIDER, &r.tenant, "a user of another tenant"),
            (OWNER, "owner", "byOwner", "guards", COLLEAGUE, &r.owner, "a colleague who does not own it"),
        ];
        for (law, suffix, rule, why, user, guard, person) in who {
            claims.extend(match guard {
                None => None,
                Some(Guarded::Yes(fact)) => {
                    let theorem =
                        add(law, suffix, &format!("Always routes {} {rule}", r.name), format!("{why} (by decide)"));
                    Some(claim(law, Answer::Holds, theorem, vec![fact.clone()], vec![]))
                }
                // What looks open may still be closed by the other guard.
                Some(Guarded::No(_)) if law == TENANT && matches!(r.owner, Some(Guarded::Unknown(_))) => {
                    let Some(Guarded::Unknown(text)) = &r.owner else { continue };
                    Some(claim(law, Answer::Open, None, vec![text.clone()], vec![]))
                }
                Some(Guarded::No(fact)) => {
                    let proof = format!("breaks {}", play(&from, &solo(user, &from)));
                    let theorem = add(law, suffix, &format!("Breaks routes {} {rule}", r.name), proof);
                    let run = vec![format!("{person} sends {} and gets through", r.route.label())];
                    Some(claim(law, Answer::Breaks, theorem, vec![fact.clone()], run))
                }
                Some(Guarded::Unknown(text)) => Some(claim(law, Answer::Open, None, vec![text.clone()], vec![])),
            });
        }

        if finals.is_empty() || (r.moves.is_empty() && !r.unclear) {
            continue;
        }
        let law = TRANSITIONS;
        let fact = status_fact(r, field, &quoted);
        if !r.is_known() {
            let text = match &r.timing {
                _ if r.unclear => {
                    format!("it may write a `{field}` that the scan could not name ({}:{})", r.route.file, r.route.line)
                }
                Some((Timing::OfAnother(other), at)) => format!(
                    "it asks for the state of a {other} and not of the {}, and the scan cannot tell what one says about the other ({at})",
                    resource.name
                ),
                Some((_, at)) => {
                    format!("the scan cannot tell whether `{field}` can change between the check and the write ({at})")
                }
                None => String::new(),
            };
            claims.push(claim(law, Answer::Open, None, vec![text], vec![]));
            continue;
        }
        let rule = "(keepsFinal final)";
        // A final state it can leave, and the state it leaves it for.
        let leaks: Vec<(&String, &String)> = finals
            .iter()
            .filter(|f| !r.atomic() || r.takes(f))
            .filter_map(|f: &String| Some((f, r.moves.iter().find(|m| *m != f)?)))
            .collect();
        if leaks.is_empty() {
            let theorem = add(law, "final", &format!("Always routes {} {rule}", r.name), "settles (by decide)".into());
            claims.push(claim(law, Answer::Holds, theorem, fact.into_iter().collect(), vec![]));
            continue;
        }
        let statement = format!("Breaks routes {} {rule}", r.name);
        if let Some((f, to)) = leaks.iter().find(|(f, _)| r.takes(f)) {
            let proof = format!("breaks {}", play(&state(f), &solo(OWNER_OF_ROW, &state(to))));
            let theorem = add(law, "final", &statement, proof);
            let run = vec![format!("a {} is `{f}`", resource.name), format!("{} makes it `{to}`", r.route.label())];
            claims.push(claim(law, Answer::Breaks, theorem, fact.into_iter().collect(), run));
            continue;
        }
        // It refuses every final state, but another route can get in between.
        let race = leaks.iter().find_map(|(f, to)| {
            reaches.iter().filter(|o| o.is_known() && o.moves.contains(f)).find_map(|other| {
                let start = states.iter().find(|s| *s != *f && r.takes(s) && other.takes(s))?;
                Some((*f, *to, other, start))
            })
        });
        let Some((f, to, other, start)) = race else {
            let text = format!(
                "{}. No route of the model moves it into {} meanwhile, but other code may",
                fact.unwrap_or_default(),
                quoted(finals)
            );
            claims.push(claim(law, Answer::Open, None, vec![text], vec![]));
            continue;
        };
        let mut steps =
            vec![format!(".arrive {} {OWNER_OF_ROW} 0", r.name), format!(".arrive {} {OWNER_OF_ROW} 0", other.name)];
        steps.extend(r.check(0));
        steps.extend(other.check(1));
        steps.extend([format!(".act 1 {}", state(f)), format!(".act 0 {}", state(to))]);
        let theorem = add(law, "final", &statement, format!("breaks {}", play(&state(start), &steps)));
        let run = vec![
            format!("a {} is `{start}`, and two requests arrive", resource.name),
            format!("{} checks `{field}` and sees `{start}`", r.route.label()),
            format!("{} makes it `{f}`", other.route.label()),
            format!("the first request goes on and makes it `{to}`"),
        ];
        let more = r.beside.as_ref().map(|column| {
            format!(
                "it also asks for `{column}`, which the model leaves out: see whether {} can reach the same {}",
                other.route.label(),
                resource.name
            )
        });
        claims.push(claim(law, Answer::Races, theorem, fact.into_iter().chain(more).collect(), run));
    }
    let _ = writeln!(theory.lean, "\nend {space}");
    theory.claims.extend(claims);
}

/// What the scan found about the status a route asks for.
fn status_fact(r: &Reach, field: &str, quoted: &dyn Fn(&[String]) -> String) -> Option<String> {
    if r.moves.is_empty() {
        return None;
    }
    let writes = quoted(&r.moves);
    Some(match (&r.accepts, &r.timing) {
        (Some(accepts), Some((how, at))) => {
            let how = match how {
                Timing::InWrite => "asked for by the statement that writes",
                Timing::Locked => "checked while the row is locked, which SQLite does not do",
                Timing::BeforeWrite => "checked before the write, with nothing to keep it still",
                Timing::Unclear | Timing::OfAnother(_) => {
                    "checked, and the scan cannot tell whether it can change before the write"
                }
                Timing::Vouched => {
                    return Some(format!("writes {writes} only from {}: {}", quoted(accepts), vouched(at)));
                }
            };
            format!("writes {writes} only from {}: {how} ({at})", quoted(accepts))
        }
        _ => format!("writes {writes} without checking `{field}` ({}:{})", r.route.file, r.route.line),
    })
}

// ------------------------------------------------------------------ creations

fn creations(theory: &mut Theory, b: &Binding, names: &mut HashSet<String>) {
    let mut opened = false;
    for route in b.routes.iter().filter(|r| r.method == "POST" && r.signed_in) {
        let keyed = b.stores_key(route);
        let Some(effect) = keyed.or(made(route, &b.routes, &b.resources)) else { continue };
        let mut claim = Claim {
            law: IDEMPOTENT.into(),
            route: route.label(),
            part: String::new(),
            resource: effect.name.clone(),
            answer: Answer::Open,
            theorem: None,
            because: vec![],
            run: vec![],
        };
        if let Some(reason) = route.vouch.get(&Guarantee::Once) {
            claim.because.push(vouched(reason));
            once(theory, names, &mut opened, route, effect, claim, [true, true, true, false]);
            continue;
        }
        let Some(key) = keyed.and(effect.idempotency_key.as_ref()) else {
            if reads_key(route) {
                claim.because.push(format!(
                    "reads an idempotency key but does not store it on the {}, and the model knows no other memory",
                    effect.name
                ));
            } else if route.must_not_repeat {
                claim.because.push("must not repeat, but has no key that tells a repeat from a new request".into());
            } else {
                continue;
            }
            theory.claims.push(claim);
            continue;
        };
        let stores = reads_key(route);
        if stores && !route.stores_sent_key {
            claim.because.push(format!(
                "reads a key, but the scan cannot trace what it stores in `{key}` of {} to it ({}:{})",
                effect.name, route.file, route.line
            ));
            theory.claims.push(claim);
            continue;
        }
        let index = format!("unique ({})", effect.key_index.join(", "));
        // A retry has to have the same value in every column of the index.
        let varies = effect.key_index.iter().filter(|c| *c != key).find(|c| {
            let field = effect.fields.iter().find(|f| f.name == **c);
            field.and_then(|f| f.references.as_ref()).is_none_or(|r| route.creates.contains(r))
        });
        let at = route
            .queries
            .iter()
            .find(|q| q.resource == effect.name && route.creates.contains(&q.resource))
            .map(|q| format!("{}:{}", q.file, q.line))
            .unwrap_or(format!("{}:{}", route.file, route.line));
        let looks = route.queries.iter().any(|q| {
            q.resource == effect.name
                && (q.by_key || ["firstOrCreate", "createOrFirst", "updateOrCreate", "upsert"].contains(&q.op.as_str()))
        });
        let has_index = !effect.key_index.is_empty();
        if stores && has_index && varies.is_some() {
            claim.because.push(format!(
                "the index is {index}, and `{}` may differ between a request and its retry",
                varies.map(String::as_str).unwrap_or("")
            ));
            theory.claims.push(claim);
            continue;
        }
        if stores && !has_index && route.takes_lock {
            claim.because.push(format!(
                "`{key}` of {} has no unique index, and the scan cannot tell what the route's lock covers ({at})",
                effect.name
            ));
            theory.claims.push(claim);
            continue;
        }
        claim.because.push(if stores {
            format!("stores the request's key in `{key}` ({at})")
        } else {
            format!("fills `{key}`, but never reads a key from the request ({at})")
        });
        claim.because.push(match has_index {
            true => format!("{} has {index}", effect.name),
            false => format!("`{key}` of {} has no unique index", effect.name),
        });
        once(theory, names, &mut opened, route, effect, claim, [stores, looks, false, has_index]);
    }
    if opened {
        theory.lean.push_str("\nend Once\n");
    }
}

/// Writes the model of one creating route, and the theorem that fits it.
fn once(
    theory: &mut Theory,
    names: &mut HashSet<String>,
    opened: &mut bool,
    route: &Route,
    effect: &Resource,
    mut claim: Claim,
    [stores, looks, atomic, unique_index]: [bool; 4],
) {
    if !std::mem::replace(opened, true) {
        theory.lean.push_str("\n/-! ## Requests that must take effect once -/\n\nnamespace Once\nopen Pruv.Creation\n");
    }
    let name = unique(names, &format!("{} creates", route.label()));
    let _ = write!(
        theory.lean,
        "\n/-- `{}` creates a {}\n{}-/\ndef {name} : Route where\n  storesKey := {stores}\n  looksFirst := {looks}\n  atomic := {atomic}\n  unique := {unique_index}\n",
        note(&route.label()),
        note(&effect.name),
        claim.because.iter().map(|f| format!("- {}\n", note(f))).collect::<String>()
    );
    let (statement, proof) = if stores && (unique_index || looks && atomic) {
        claim.answer = Answer::Holds;
        ("Once", "once (by decide)".to_string())
    } else {
        // Looking first helps against a retry that comes later, if there is a key to look for.
        let overlap = stores && looks;
        claim.answer = if overlap { Answer::Races } else { Answer::Breaks };
        claim.run = match overlap {
            true => vec![
                "the same request arrives twice".into(),
                format!("both look for a {} with its key, and find none", effect.name),
                format!("both create a {}", effect.name),
            ],
            false => vec![
                format!("{} creates a {}", route.label(), effect.name),
                "the same request arrives again and creates another".into(),
            ],
        };
        let steps = match looks && !atomic {
            true => "[.arrive 0, .arrive 0, .look 0, .look 1, .insert 0, .insert 1]",
            false => "[.arrive 0, .arrive 0, .insert 0, .insert 1]",
        };
        ("Repeats", format!("repeats {steps} (by decide)"))
    };
    let _ = writeln!(theory.lean, "\ntheorem {name}_law : {statement} {name} :=\n  {proof}");
    let full = format!("App.Once.{name}_law");
    theory.theorems.push(full.clone());
    claim.theorem = Some(full);
    theory.claims.push(claim);
}

// ------------------------------------------------------------------ names

/// `POST /api/v1/orders/{order}/void` as a name that Lean accepts. Text from the
/// app gets into the file only through here and through `note`.
fn ident(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_string();
    if out.starts_with(|c: char| c.is_ascii_alphabetic()) { out } else { format!("x{out}") }
}

fn unique(taken: &mut HashSet<String>, text: &str) -> String {
    let base = ident(&text.to_lowercase());
    let mut name = base.clone();
    let mut n = 1;
    while !taken.insert(name.clone()) {
        n += 1;
        name = format!("{base}_{n}");
    }
    name
}

/// Text inside a comment: it must not end the comment, or open another.
fn note(text: &str) -> String {
    text.replace(['\n', '\r'], " ").replace("-/", "- /").replace("/-", "/ -")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_the_app_cannot_leave_its_place() {
        assert_eq!(ident("POST /a/{b}/-/#eval"), "POST_a_b_eval");
        assert_eq!(ident("2fa"), "x2fa");
        assert_eq!(note("/a/-/ #eval x"), "/a/ - / #eval x");
        assert_eq!(note("a\n-/"), "a - /");
        for nasty in ["-/", "/-", "--/", "/--/", "-/-", "/-/"] {
            let safe = note(nasty);
            assert!(!safe.contains("-/") && !safe.contains("/-"), "{nasty} became {safe}");
        }
    }
}
