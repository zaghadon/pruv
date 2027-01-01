//! Turns laws and a binding into concrete checks: ordered HTTP requests with
//! an expectation on each. The plan is the same for every stack.
//!
//! Every check that expects a refusal ends in a positive control. A refusal only
//! means something if the same request succeeds for someone who may make it.

use crate::laws::{IDEMPOTENT, OWNER, TENANT, TRANSITIONS};
use crate::model::*;
use crate::scan::names::snake;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// One burst of parallel copies missed a real race in up to 6 of 16 tries on the
/// benchmark's app. Repeating the burst helped, sending more copies did not.
const PARALLEL_RETRIES: usize = 6;
const PARALLEL_ROUNDS: usize = 8;
const NEW_TEXT: &str = "pruv {{run}}";
const CHANGED_TEXT: &str = "pruv {{run}} changed";

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub id: String,
    #[serde(skip)]
    pub law: String,
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub route: String,
    /// Needs real concurrency, which an in-process test runner cannot give.
    #[serde(skip)]
    pub needs_server: bool,
    /// Where the source looks wrong, if this check fails. A hint, never a verdict.
    #[serde(skip)]
    pub leads: Vec<String>,
    pub steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Must work, or the check says nothing.
    Setup,
    /// The request the law forbids.
    Attack,
    /// What the attack left behind.
    Observe,
    /// The same request, made legitimately. Must work, or the check says nothing.
    Control,
}

#[derive(Clone, Debug, Serialize)]
pub struct Step {
    pub phase: Phase,
    pub does: String,
    #[serde(rename = "as")]
    pub actor: String,
    pub send: String,
    /// Come in through the web session, although sign-in gives a token.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub session: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    /// Send this many copies at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<usize>,
    /// Take one row of a list: `first`, or the row with this id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    /// Remember the record under this name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep: Option<String>,
    /// Remember the number of rows under this name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_count: Option<String>,
    /// Count only rows with these values.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub only_rows: BTreeMap<String, String>,
    pub expect: Expect,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "is", rename_all = "kebab-case")]
pub enum Expect {
    /// 2xx.
    Ok,
    /// Nothing about this answer matters. What it leaves behind does.
    Anything,
    /// 2xx or 4xx. The answer settles nothing, what it leaves behind does.
    Answered,
    /// 4xx. `accepting_is_enough`: a 2xx is a violation by itself, because the route creates something.
    Refused {
        accepting_is_enough: bool,
    },
    /// 4xx, or an answer without content. `id`: a 2xx counts only if it carries this record.
    #[serde(rename = "refused-or-empty")]
    RefusedOrEmpty {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// 2xx with at least one row or a record.
    NotEmpty,
    RowsHave {
        id: String,
    },
    RowsLack {
        id: String,
    },
    /// The record equals the one kept under this name, timestamps aside.
    SameAs {
        kept: String,
    },
    Field {
        name: String,
        value: String,
    },
    /// A refusal, or the very record kept under this name. A different record is a duplicate.
    SameRecord {
        kept: String,
    },
    /// 2xx with a record other than the one kept under this name.
    OtherRecord {
        kept: String,
    },
    /// Rows counted now, compared with a count kept earlier.
    Count {
        base: String,
        plus: usize,
    },
}

/// A place where a law applies or might apply, and no check was made.
#[derive(Clone, Debug, Serialize)]
pub struct Gap {
    pub law: String,
    pub check: String,
    pub route: String,
    pub outcome: GapKind,
    pub why: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GapKind {
    /// The law has nothing to say here.
    NotApplicable,
    /// The binding lacks a fact the check needs.
    NeedsBinding,
    /// The check exists, but this kind of run cannot carry it out.
    NotEvaluated,
}

#[derive(Default)]
pub struct Plan {
    pub checks: Vec<Check>,
    pub gaps: Vec<Gap>,
}

/// The test users each check draws on. Where each user is their own tenant,
/// A and B are two ordinary users: a privileged one may see everything.
pub struct Cast {
    /// Tenant A, with the widest rights available.
    lead_a: Actor,
    /// Tenant B, with the widest rights available, so a refusal is about the tenant and not the role.
    lead_b: Actor,
    /// Tenant A, no privileged role.
    plain_a: Option<Actor>,
    /// Tenant A, no privileged role, a different person.
    other_plain_a: Option<Actor>,
}

impl Cast {
    pub fn choose(binding: &Binding, actors: &Actors) -> Result<Cast, String> {
        let privileged = binding.principal.as_ref().map(|p| p.privileged_roles.clone()).unwrap_or_default();
        let is_privileged = |a: &Actor| a.role.as_ref().is_some_and(|r| privileged.contains(r));
        if binding.users_are_tenants() {
            let ordinary: Vec<&Actor> = actors.actors.iter().filter(|a| !is_privileged(a)).collect();
            let a = *ordinary.first().ok_or("the actors file needs two users without a privileged role")?;
            let others = || ordinary.iter().copied().filter(|x| x.identifier != a.identifier);
            let b = others().find(|x| x.tenant != a.tenant).or(others().next());
            let b = b.ok_or("each user of this app is their own tenant, so the actors file needs a second user without a privileged role")?;
            return Ok(Cast {
                lead_a: a.clone(),
                lead_b: b.clone(),
                plain_a: Some(b.clone()),
                other_plain_a: Some(a.clone()),
            });
        }
        let first = actors.actors.first().ok_or("the actors file lists nobody")?;
        // Without a tenant there is nothing to isolate, and everyone stands on one side.
        let one_side = binding.tenant.is_none();
        let in_tenant = |same: bool| -> Vec<&Actor> {
            actors.actors.iter().filter(|a| (one_side || a.tenant == first.tenant) == same).collect()
        };
        let (a, b) = (in_tenant(true), in_tenant(false));
        let lead = |list: &[&Actor]| list.iter().find(|x| is_privileged(x)).or(list.first()).map(|x| (*x).clone());
        let plain: Vec<Actor> = a.iter().filter(|x| !is_privileged(x)).map(|x| (*x).clone()).collect();
        Ok(Cast {
            lead_a: lead(&a).ok_or("the actors file lists nobody")?,
            lead_b: lead(&b)
                .or(lead(&a).filter(|_| one_side))
                .ok_or("the actors file needs users in two different tenants")?,
            plain_a: plain.first().cloned(),
            other_plain_a: plain.get(1).cloned(),
        })
    }
}

pub fn plan(binding: &Binding, cast: &Cast, has_server: bool) -> Plan {
    let planner = Planner { b: binding, cast };
    let mut plan = Plan::default();
    planner.tenant_isolation(&mut plan);
    planner.object_ownership(&mut plan);
    planner.idempotent_effect(&mut plan);
    planner.legal_transitions(&mut plan);
    if !has_server {
        let (keep, drop): (Vec<Check>, Vec<Check>) = plan.checks.into_iter().partition(|c| !c.needs_server);
        plan.checks = keep;
        plan.gaps.extend(drop.into_iter().map(|c| Gap {
            law: c.law,
            check: c.name,
            route: c.route,
            outcome: GapKind::NotEvaluated,
            why: "needs parallel requests to a running server; this stack's checks run inside one PHP process".into(),
        }));
    }
    plan
}

/// How body values are chosen.
#[derive(Clone, Copy, PartialEq)]
enum Amount {
    /// Numbers with headroom, for a record that later requests draw down.
    Roomy,
    /// The smallest number allowed, so the same request could succeed twice.
    Smallest,
    /// The full figure of the record acted on, so the action completes.
    Full,
}

/// Collects the steps of one check.
struct Draft {
    steps: Vec<Step>,
    names: HashMap<String, usize>,
}

/// A record available to later steps: its resource and the name it was kept under.
#[derive(Clone)]
struct Held {
    resource: String,
    name: String,
}

type Attempt<T> = Result<T, String>;

struct Planner<'b> {
    b: &'b Binding,
    cast: &'b Cast,
}

impl Draft {
    fn new() -> Draft {
        Draft { steps: vec![], names: HashMap::new() }
    }
    fn name(&mut self, base: &str) -> String {
        let n = self.names.entry(base.to_string()).or_default();
        *n += 1;
        if *n == 1 { base.to_string() } else { format!("{base}{n}") }
    }
    fn push(
        &mut self,
        phase: Phase,
        does: impl Into<String>,
        actor: &Actor,
        send: String,
        expect: Expect,
    ) -> &mut Step {
        self.steps.push(Step {
            phase,
            does: does.into(),
            actor: actor.alias.clone(),
            send,
            session: false,
            headers: BTreeMap::new(),
            json: None,
            times: None,
            pick: None,
            keep: None,
            keep_count: None,
            only_rows: BTreeMap::new(),
            expect,
        });
        self.steps.last_mut().unwrap()
    }
}

impl<'b> Planner<'b> {
    // -------------------------------------------------------------- facts

    /// A resource belongs to a tenant if it carries the key, is the tenant, or hangs off something that does.
    ///
    /// Where each user is their own tenant only the key counts. A review may be
    /// public although the order it points at is not.
    fn is_tenant_owned(&self, name: &str) -> bool {
        if self.b.users_are_tenants() {
            return self.b.resource(name).is_some_and(|r| r.tenant_key.is_some());
        }
        self.tenant_owned(name, 0)
    }

    /// Why a target is not checked for isolation.
    fn not_owned(&self, target: &str) -> (GapKind, String) {
        let private = |f: &&Field| f.references.as_deref().is_some_and(|r| self.is_tenant_owned(r));
        if !self.b.users_are_tenants() {
            return (GapKind::NotApplicable, format!("{target} does not belong to a tenant"));
        }
        if self.b.tenant.as_ref().is_some_and(|t| t.model == target) {
            return (
                GapKind::NeedsBinding,
                format!(
                    "nothing shows whether users may see or change one another. If not, set `tenant_key` of {target} to `id`"
                ),
            );
        }
        match self.b.resource(target).and_then(|r| r.fields.iter().filter(|f| f.required).find(private)) {
            Some(f) => {
                let parent = f.references.as_deref().unwrap_or("");
                (
                    GapKind::NeedsBinding,
                    format!(
                        "a {target} points at a {parent}, which is private, but nothing shows that it is private too. If it is, set its `tenant_key` to `{}`",
                        f.name
                    ),
                )
            }
            None => (GapKind::NotApplicable, format!("nothing shows that a {target} is private to one user")),
        }
    }
    fn tenant_owned(&self, name: &str, depth: usize) -> bool {
        let Some(r) = self.b.resource(name) else { return false };
        if r.tenant_key.is_some() || self.b.tenant.as_ref().is_some_and(|t| t.model == name) {
            return true;
        }
        let user = self.b.principal.as_ref().map(|p| p.model.as_str());
        depth < 3
            && r.fields
                .iter()
                .filter_map(|f| f.references.as_deref())
                .any(|t| Some(t) != user && t != name && self.tenant_owned(t, depth + 1))
    }

    fn target<'r>(&self, route: &'r Route) -> Option<&'r str> {
        route.params.last().and_then(|p| p.resource.as_deref())
    }

    fn listed(&self, route: &Route) -> Option<&'b Resource> {
        listed(route, &self.b.routes, &self.b.resources)
    }

    /// Routes that the test users can call.
    fn routes(&self) -> impl Iterator<Item = &'b Route> {
        self.b.routes.iter().filter(|r| r.signed_in && self.out_of_reach(r).is_none())
    }

    fn out_of_reach(&self, route: &Route) -> Option<(GapKind, String)> {
        if route.needs_signature {
            return Some((GapKind::NotEvaluated, "its URL has to be signed by the app".into()));
        }
        let lets_in = |a: &Actor| a.role.as_ref().is_some_and(|r| route.roles.contains(r));
        if route.roles.is_empty() || lets_in(&self.cast.lead_a) && lets_in(&self.cast.lead_b) {
            return None;
        }
        let roles = route.roles.join(" or ");
        let high = |r: &String| self.b.principal.as_ref().is_some_and(|p| p.privileged_roles.contains(r));
        if self.b.users_are_tenants() && route.roles.iter().all(high) {
            return Some((GapKind::NotApplicable, format!("only for {roles}, who may act on every user's records")));
        }
        Some((GapKind::NeedsBinding, format!("only {roles} gets in, and the test users have other roles")))
    }

    fn detail_route(&self, resource: &str) -> Option<&'b Route> {
        self.routes()
            .filter(|r| r.method == "GET" && r.is_detail() && self.target(r) == Some(resource))
            .min_by_key(|r| r.by_session)
    }

    fn list_route(&self, resource: &str) -> Option<&'b Route> {
        let lists =
            |r: &&Route| r.method == "GET" && r.params.is_empty() && self.listed(r).is_some_and(|x| x.name == resource);
        // The app's own API first. A web page may answer with HTML.
        let api_first = self.routes().filter(lists).min_by_key(|r| r.by_session);
        api_first.or_else(|| self.b.routes.iter().filter(|r| !r.signed_in).find(lists))
    }

    // -------------------------------------------------------------- building blocks

    /// Fills the parameters of a path from the records at hand.
    fn path(&self, route: &Route, have: &[Held]) -> Attempt<String> {
        let mut path = route.path.clone();
        for param in &route.params {
            let resource =
                param.resource.as_deref().ok_or(format!("nobody knows which resource `{}` names", param.name))?;
            let value = have
                .iter()
                .rev()
                .find(|h| h.resource == resource)
                .map(|h| {
                    let name = snake(&param.name);
                    let names_column = name != "id"
                        && self.b.resource(resource).is_some_and(|r| r.fields.iter().any(|f| f.name == name));
                    let key = param.key.clone().or(names_column.then_some(name)).unwrap_or("id".into());
                    format!("{{{{{}.{key}}}}}", h.name)
                })
                .or_else(|| {
                    have.iter().find_map(|h| {
                        let link = self
                            .b
                            .resource(&h.resource)?
                            .fields
                            .iter()
                            .find(|f| f.references.as_deref() == Some(resource))?;
                        Some(format!("{{{{{}.{}}}}}", h.name, link.name))
                    })
                })
                .ok_or(format!("no {resource} at hand to fill `{}`", param.name))?;
            path = path.replace(&format!("{{{}}}", param.name), &value);
        }
        Ok(path)
    }

    /// Adds the steps that give `actor` a record of `resource`.
    fn obtain(&self, d: &mut Draft, resource: &str, actor: &Actor, phase: Phase, depth: usize) -> Attempt<Held> {
        if depth > 4 {
            return Err(format!("creating a {resource} needs too many other records first"));
        }
        let mut makers: Vec<&Route> = self
            .routes()
            .filter(|r| r.method == "POST" && r.creates.iter().any(|c| c == resource))
            .filter(|r| self.listed(r).is_some_and(|x| x.name == resource) || r.creates.len() == 1)
            .collect();
        makers.sort_by_key(|r| r.params.len());
        let mut why = format!("no route creates or lists a {resource}");
        for route in makers {
            let mark = d.steps.len();
            match self.create(d, route, resource, actor, phase, depth) {
                Ok(held) => return Ok(held),
                Err(reason) => {
                    d.steps.truncate(mark);
                    why = reason;
                }
            }
        }
        if let Some(route) = self.list_route(resource) {
            let name = d.name(&snake(resource));
            let step = d.push(
                phase,
                format!("{} takes a {resource} from the list", actor.alias),
                actor,
                format!("GET {}", route.path),
                Expect::Ok,
            );
            step.pick = Some("first".into());
            step.keep = Some(name.clone());
            return Ok(Held { resource: resource.into(), name });
        }
        Err(why)
    }

    fn create(
        &self,
        d: &mut Draft,
        route: &Route,
        resource: &str,
        actor: &Actor,
        phase: Phase,
        depth: usize,
    ) -> Attempt<Held> {
        let mut have = vec![];
        if let Some(parent) = self.target(route) {
            have.push(self.obtain(d, parent, actor, phase, depth + 1)?);
        }
        let body = self.body(d, route, actor, Amount::Roomy, have.last(), phase, depth)?;
        let path = self.path(route, &have)?;
        let name = d.name(&snake(resource));
        let headers = self.headers(route, &name);
        let step =
            d.push(phase, format!("{} creates a {resource}", actor.alias), actor, format!("POST {path}"), Expect::Ok);
        step.json = Some(with_key(route, &body, &name));
        step.headers = headers;
        step.keep = Some(name.clone());
        Ok(Held { resource: resource.into(), name })
    }

    fn headers(&self, route: &Route, label: &str) -> BTreeMap<String, String> {
        let mut headers: BTreeMap<String, String> = route
            .headers
            .iter()
            .map(|h| {
                (h.clone(), if h.contains("idempoten") { format!("pruv-{{{{run}}}}-{label}") } else { "pruv".into() })
            })
            .collect();
        // A route that stores a key gets one even if the handler never reads the
        // header. Not reading it is the bug the idempotency law looks for.
        if self.stores_key(route).is_some() && !reads_key(route) {
            headers.insert("idempotency-key".into(), format!("pruv-{{{{run}}}}-{label}"));
        }
        headers
    }

    fn stores_key(&self, route: &Route) -> Option<&'b Resource> {
        route.creates.iter().filter_map(|c| self.b.resource(c)).find(|r| r.idempotency_key.is_some())
    }

    #[allow(clippy::too_many_arguments)]
    fn body(
        &self,
        d: &mut Draft,
        route: &Route,
        actor: &Actor,
        amount: Amount,
        acted_on: Option<&Held>,
        phase: Phase,
        depth: usize,
    ) -> Attempt<Value> {
        let mut chosen: Vec<&BodyField> =
            route.body.iter().filter(|f| f.required || f.example.is_some() && route.method == "POST").collect();
        if chosen.is_empty() && matches!(route.method.as_str(), "PATCH" | "PUT") {
            let plain = |f: &&BodyField| f.references.is_none() && !matches!(f.name.as_str(), "status" | "state");
            chosen.extend(
                route.body.iter().filter(plain).find(|f| f.kind == FieldType::Text).or(route.body.iter().find(plain)),
            );
        }
        let mut body = Map::new();
        for field in chosen {
            let value = self.value(d, field, actor, amount, acted_on, phase, depth)?;
            // An update must differ from what creation wrote, or a change would go unseen.
            let value = match value {
                Value::String(s) if s == NEW_TEXT && matches!(route.method.as_str(), "PATCH" | "PUT") => {
                    json!(CHANGED_TEXT)
                }
                other => other,
            };
            body.insert(field.name.clone(), value);
        }
        Ok(Value::Object(body))
    }

    #[allow(clippy::too_many_arguments)]
    fn value(
        &self,
        d: &mut Draft,
        field: &BodyField,
        actor: &Actor,
        amount: Amount,
        acted_on: Option<&Held>,
        phase: Phase,
        depth: usize,
    ) -> Attempt<Value> {
        if let Some(example) = &field.example {
            return Ok(example.clone());
        }
        if let Some(target) = &field.references {
            if let Some(held) = acted_on.filter(|h| h.resource == *target) {
                return Ok(json!(format!("{{{{{}.id}}}}", held.name)));
            }
            let held = self.obtain(d, target, actor, phase, depth + 1).map_err(|why| {
                format!("`{}` needs a {target}: {why}. Set an `example` for it in the binding", field.name)
            })?;
            return Ok(json!(format!("{{{{{}.id}}}}", held.name)));
        }
        let name = snake(&field.name);
        let clamp = |n: i64| n.max(field.min.unwrap_or(n)).min(field.max.unwrap_or(i64::MAX));
        Ok(match field.kind {
            FieldType::Int | FieldType::Decimal => match amount {
                Amount::Roomy => json!(clamp(100)),
                Amount::Smallest => json!(clamp(1)),
                Amount::Full => {
                    let same = acted_on.filter(|h| {
                        self.b.resource(&h.resource).is_some_and(|r| r.fields.iter().any(|f| f.name == name))
                    });
                    match same {
                        Some(held) => json!(format!("{{{{{}.{name}}}}}", held.name)),
                        None => json!(clamp(1)),
                    }
                }
            },
            FieldType::Bool => json!(true),
            FieldType::Date => json!("2035-01-01"),
            FieldType::Json => json!({}),
            FieldType::Uuid => json!("{{uuid}}"),
            FieldType::Text | FieldType::Unknown => match name.as_str() {
                n if n.contains("email") => json!("pruv-{{run}}@example.test"),
                n if n.contains("url") || n.contains("website") => json!("https://example.test/{{run}}"),
                "currency" => json!("USD"),
                "slug" => json!("pruv-{{run}}"),
                _ => json!(NEW_TEXT),
            },
        })
    }

    /// Reads a record back as someone who may see it.
    fn read_back(
        &self,
        d: &mut Draft,
        held: &Held,
        reader: &Actor,
        phase: Phase,
        does: &str,
        expect: Expect,
    ) -> Attempt<usize> {
        let (send, pick) = if let Some(route) = self.detail_route(&held.resource) {
            (format!("GET {}", self.path(route, std::slice::from_ref(held))?), None)
        } else if let Some(route) = self.list_route(&held.resource) {
            (format!("GET {}", route.path), Some(format!("{{{{{}.id}}}}", held.name)))
        } else {
            return Err(format!("no route reads a {} back, so a change could go unnoticed", held.resource));
        };
        d.push(phase, does, reader, send, expect).pick = pick;
        Ok(d.steps.len() - 1)
    }

    fn snapshot(&self, d: &mut Draft, held: &Held, reader: &Actor) -> Attempt<String> {
        let name = d.name("before");
        let at = self.read_back(
            d,
            held,
            reader,
            Phase::Setup,
            &format!("{} reads the {} before the attempt", reader.alias, held.resource),
            Expect::Ok,
        )?;
        d.steps[at].keep = Some(name.clone());
        Ok(name)
    }

    /// The state a new record starts in: the one that is asked for but that no route writes.
    fn first_state(&self, resource: &str) -> Option<&'b str> {
        let status = self.b.resource(resource)?.status.as_ref()?;
        if let Some(start) = &status.starts_as {
            return Some(start);
        }
        let states = &status.states;
        let used = |pick: fn(&Route) -> &Vec<StatusUse>, state: &str| {
            self.routes().any(|r| pick(r).iter().any(|u| u.resource == resource && u.state == state))
        };
        let mut found = states.iter().filter(|s| used(|r| &r.requires_status, s) && !used(|r| &r.writes_status, s));
        match (found.next(), found.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    }

    /// Moves a new record to a state `route` accepts, by the shortest chain of
    /// other routes: an order has to be started before it can be finished.
    fn ready(&self, d: &mut Draft, route: &Route, held: &Held, actor: &Actor, phase: Phase) -> Attempt<()> {
        let accepts = |r: &Route, state: &str| {
            let mut asked = r.requires_status.iter().filter(|u| u.resource == held.resource).peekable();
            asked.peek().is_none() || asked.any(|u| u.state == state)
        };
        let Some(start) = self.first_state(&held.resource) else { return Ok(()) };
        let mut seen = vec![start];
        let mut paths: VecDeque<(&str, Vec<&Route>)> = VecDeque::from([(start, vec![])]);
        while let Some((state, path)) = paths.pop_front() {
            if accepts(route, state) {
                for step in path {
                    self.act(d, phase, step, held, actor, actor, Amount::Full, Expect::Ok)?;
                }
                return Ok(());
            }
            for next in self.routes().filter(|r| self.target(r) == Some(&held.resource) && accepts(r, state)) {
                let mut to = next.writes_status.iter().filter(|u| u.resource == held.resource);
                // A route with several outcomes does not lead anywhere for certain.
                if let (Some(only), None) = (to.next(), to.next())
                    && !seen.contains(&only.state.as_str())
                {
                    seen.push(&only.state);
                    paths.push_back((&only.state, [path.clone(), vec![next]].concat()));
                }
            }
        }
        Err(format!("no chain of routes brings a new {} to a state that {} accepts", held.resource, route.label()))
    }

    /// Adds a write by `actor` on `held`.
    #[allow(clippy::too_many_arguments)]
    fn act(
        &self,
        d: &mut Draft,
        phase: Phase,
        route: &Route,
        held: &Held,
        actor: &Actor,
        body_actor: &Actor,
        amount: Amount,
        expect: Expect,
    ) -> Attempt<()> {
        let before = d.steps.len();
        let body = self.body(
            d,
            route,
            body_actor,
            amount,
            Some(held),
            if phase == Phase::Control { Phase::Control } else { Phase::Setup },
            1,
        )?;
        debug_assert!(d.steps.len() >= before);
        let path = self.path(route, std::slice::from_ref(held))?;
        let label = d.name("write");
        let headers = self.headers(route, &label);
        let has_body = body.as_object().is_some_and(|b| !b.is_empty());
        let does = format!("{} sends {} on that {}", actor.alias, route.label(), held.resource);
        let step = d.push(phase, does, actor, format!("{} {path}", route.method), expect);
        step.headers = headers;
        step.json = has_body.then_some(body);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        plan: &mut Plan,
        law: &str,
        name: &str,
        route: &Route,
        needs_server: bool,
        leads: Vec<String>,
        built: Attempt<Vec<Step>>,
    ) {
        self.record_as(plan, law, name, route, "", needs_server, leads, built);
    }

    #[allow(clippy::too_many_arguments)]
    fn record_as(
        &self,
        plan: &mut Plan,
        law: &str,
        name: &str,
        route: &Route,
        detail: &str,
        needs_server: bool,
        leads: Vec<String>,
        built: Attempt<Vec<Step>>,
    ) {
        let route_label = if detail.is_empty() { route.label() } else { format!("{} {detail}", route.label()) };
        match built {
            Ok(mut steps) => {
                for step in &mut steps {
                    step.session = self.b.routes.iter().any(|r| r.by_session && sends_to(&step.send, r));
                }
                plan.checks.push(Check {
                    id: format!("{law}/{name} {route_label}"),
                    law: law.into(),
                    name: name.into(),
                    route: route_label,
                    needs_server,
                    leads,
                    steps,
                })
            }
            Err(why) => plan.gaps.push(Gap {
                law: law.into(),
                check: name.into(),
                route: route_label,
                outcome: GapKind::NeedsBinding,
                why,
            }),
        }
    }

    fn skip(&self, plan: &mut Plan, law: &str, check: &str, route: &Route, outcome: GapKind, why: impl Into<String>) {
        plan.gaps.push(Gap { law: law.into(), check: check.into(), route: route.label(), outcome, why: why.into() });
    }

    // -------------------------------------------------------------- tenant isolation

    fn tenant_isolation(&self, plan: &mut Plan) {
        for route in self.b.routes.iter().filter(|r| r.signed_in) {
            if let Some((outcome, why)) = self.out_of_reach(route) {
                self.skip(plan, TENANT, "any", route, outcome, why);
            } else if self.b.tenant.is_none() {
                self.skip(plan, TENANT, "any", route, GapKind::NeedsBinding, "the binding names no tenant");
            }
        }
        if self.b.tenant.is_none() {
            return;
        }
        for route in self.routes() {
            let leads = self.unscoped_queries(route);
            if !route.params.is_empty() {
                let name = if route.method == "GET" { "foreign-read" } else { "foreign-write" };
                let Some(target) = self.target(route) else {
                    self.skip(
                        plan,
                        TENANT,
                        name,
                        route,
                        GapKind::NeedsBinding,
                        "the last path parameter names no known resource",
                    );
                    continue;
                };
                // `/orders/{order}/items/{item}` goes through an order, so the item is as private as that.
                if !route.params.iter().filter_map(|p| p.resource.as_deref()).any(|r| self.is_tenant_owned(r)) {
                    let (outcome, why) = self.not_owned(target);
                    self.skip(plan, TENANT, name, route, outcome, why);
                    continue;
                }
                let built = if route.method == "GET" {
                    self.foreign_read(route, target)
                } else {
                    self.foreign_write(route, target)
                };
                self.record(plan, TENANT, name, route, false, leads, built);
                continue;
            }
            let listed = self.listed(route).filter(|r| self.is_tenant_owned(&r.name));
            if route.method == "GET" {
                match listed {
                    Some(r) if route.reads.contains(&r.name) => self.record(
                        plan,
                        TENANT,
                        "foreign-list",
                        route,
                        false,
                        leads,
                        self.foreign_list(route, &r.name),
                    ),
                    _ => self.skip(
                        plan,
                        TENANT,
                        "foreign-list",
                        route,
                        GapKind::NotApplicable,
                        "does not list records of a tenant",
                    ),
                }
                continue;
            }
            let mut any = false;
            for field in &route.body {
                let Some(target) = field.references.as_deref().filter(|t| self.is_tenant_owned(t)) else { continue };
                any = true;
                let detail = format!("({})", field.name);
                self.record_as(
                    plan,
                    TENANT,
                    "foreign-reference",
                    route,
                    &detail,
                    false,
                    leads.clone(),
                    self.foreign_reference(route, field, target),
                );
            }
            if !any {
                self.skip(
                    plan,
                    TENANT,
                    "foreign-reference",
                    route,
                    GapKind::NotApplicable,
                    "takes no reference to another record",
                );
            }
        }
    }

    fn foreign_read(&self, route: &Route, target: &str) -> Attempt<Vec<Step>> {
        let (a, b) = (&self.cast.lead_a, &self.cast.lead_b);
        let mut d = Draft::new();
        let held = self.obtain(&mut d, target, a, Phase::Setup, 0)?;
        let mut id = None;
        if route.is_detail() {
            id = Some(format!("{{{{{}.id}}}}", held.name));
        } else if let Some(child) = self.listed(route) {
            // Put something in the list, or an empty answer would prove nothing.
            let maker = self
                .routes()
                .find(|r| r.method == "POST" && self.target(r) == Some(target) && r.creates.contains(&child.name))
                .ok_or(format!("no route adds a {} to a {target}, so the list may be empty for everyone", child.name));
            if let Ok(maker) = maker {
                self.ready(&mut d, maker, &held, a, Phase::Setup)?;
                self.act(&mut d, Phase::Setup, maker, &held, a, a, Amount::Smallest, Expect::Ok)?;
            }
        }
        let path = self.path(route, std::slice::from_ref(&held))?;
        d.push(
            Phase::Attack,
            format!("{} of another tenant requests it", b.alias),
            b,
            format!("GET {path}"),
            Expect::RefusedOrEmpty { id },
        );
        d.push(Phase::Control, format!("{} requests the same", a.alias), a, format!("GET {path}"), Expect::NotEmpty);
        Ok(d.steps)
    }

    fn foreign_write(&self, route: &Route, target: &str) -> Attempt<Vec<Step>> {
        let (a, b) = (&self.cast.lead_a, &self.cast.lead_b);
        let mut d = Draft::new();
        let held = self.obtain(&mut d, target, a, Phase::Setup, 0)?;
        self.ready(&mut d, route, &held, a, Phase::Setup)?;
        let before = self.snapshot(&mut d, &held, a)?;
        // The body is one that works for tenant A, so only the caller is wrong.
        self.act(&mut d, Phase::Attack, route, &held, b, a, Amount::Smallest, refused(route))?;
        self.read_back(
            &mut d,
            &held,
            a,
            Phase::Observe,
            &format!("{} reads it again", a.alias),
            Expect::SameAs { kept: before },
        )?;
        self.act(&mut d, Phase::Control, route, &held, a, a, Amount::Smallest, Expect::Ok)?;
        Ok(d.steps)
    }

    fn foreign_list(&self, route: &Route, resource: &str) -> Attempt<Vec<Step>> {
        let (a, b) = (&self.cast.lead_a, &self.cast.lead_b);
        let mut d = Draft::new();
        let held = self.obtain(&mut d, resource, a, Phase::Setup, 0)?;
        let id = format!("{{{{{}.id}}}}", held.name);
        d.push(
            Phase::Attack,
            format!("{} of another tenant lists", b.alias),
            b,
            format!("GET {}", route.path),
            Expect::RowsLack { id: id.clone() },
        );
        d.push(Phase::Control, format!("{} lists", a.alias), a, format!("GET {}", route.path), Expect::RowsHave { id });
        Ok(d.steps)
    }

    fn foreign_reference(&self, route: &Route, field: &BodyField, target: &str) -> Attempt<Vec<Step>> {
        let (a, b) = (&self.cast.lead_a, &self.cast.lead_b);
        let mut d = Draft::new();
        let foreign = self.obtain(&mut d, target, a, Phase::Setup, 0)?;
        let own = self.obtain(&mut d, target, b, Phase::Setup, 0)?;
        let mut body = self.body(&mut d, route, b, Amount::Roomy, Some(&own), Phase::Setup, 1)?;
        let mut send = |phase, held: &Held, does: String, expect| {
            body[&field.name] = json!(format!("{{{{{}.id}}}}", held.name));
            let label = d.name("write");
            let headers = self.headers(route, &label);
            let step = d.push(phase, does, b, format!("{} {}", route.method, route.path), expect);
            step.json = Some(body.clone());
            step.headers = headers;
        };
        send(
            Phase::Attack,
            &foreign,
            format!("{} points at the other tenant's {target}", b.alias),
            Expect::Refused { accepting_is_enough: true },
        );
        send(Phase::Control, &own, format!("{} points at their own {target}", b.alias), Expect::Ok);
        Ok(d.steps)
    }

    fn unscoped_queries(&self, route: &Route) -> Vec<String> {
        let key = |name: &str| self.b.resource(name).and_then(|r| r.tenant_key.as_deref()).unwrap_or("the tenant key");
        route
            .queries
            .iter()
            .filter(|q| q.names_tenant == Some(false))
            .map(|q| format!("{}:{} looks up {} without `{}`", q.file, q.line, q.resource, key(&q.resource)))
            .collect()
    }

    // -------------------------------------------------------------- object ownership

    fn object_ownership(&self, plan: &mut Plan) {
        for route in self.routes().filter(|r| r.is_detail() && matches!(r.method.as_str(), "PATCH" | "PUT" | "DELETE"))
        {
            let owned =
                self.target(route).and_then(|t| self.b.resource(t)).and_then(|r| Some((r, r.ownership.as_ref()?)));
            let Some((resource, ownership)) = owned else {
                self.skip(
                    plan,
                    OWNER,
                    "non-owner-write",
                    route,
                    GapKind::NotApplicable,
                    "the resource has no owner key",
                );
                continue;
            };
            if self.b.users_are_tenants() && resource.tenant_key.as_ref() == Some(&ownership.key) {
                self.skip(
                    plan,
                    OWNER,
                    "non-owner-write",
                    route,
                    GapKind::NotApplicable,
                    "each user is their own tenant, so foreign-write tries this",
                );
                continue;
            }
            if !ownership.restricts_changes {
                self.skip(
                    plan,
                    OWNER,
                    "non-owner-write",
                    route,
                    GapKind::NeedsBinding,
                    format!(
                        "{} has `{}`, but nothing shows that only the owner may change it",
                        resource.name, ownership.key
                    ),
                );
                continue;
            }
            let names: Vec<&str> = ownership.evidence.iter().map(|g| g.name.as_str()).collect();
            // `can('update', ...)` on something the scan could not name still counts as a call to an `update` policy.
            let short = |name: &str| name.rsplit("::").next().unwrap_or("").to_string();
            let same = |a: &str, b: &str| a == b || (!a.contains("::") || !b.contains("::")) && short(a) == short(b);
            let guarded = route.guards.iter().any(|g| names.iter().any(|n| same(n, g)));
            let mut leads = vec![];
            if !guarded && !names.is_empty() {
                let write = route.queries.iter().find(|q| {
                    route.updates.contains(&q.resource) && q.op.contains("update")
                        || q.op.contains("delete")
                        || q.op == "save"
                });
                let line = write.map(|q| q.line).unwrap_or(route.line);
                leads.push(format!("{}:{line} writes without calling {}", route.file, names.join(" or ")));
            }
            self.record(
                plan,
                OWNER,
                "non-owner-write",
                route,
                false,
                leads,
                self.non_owner_write(route, &resource.name),
            );
        }
    }

    fn non_owner_write(&self, route: &Route, target: &str) -> Attempt<Vec<Step>> {
        let attacker = self
            .cast
            .plain_a
            .as_ref()
            .ok_or("the actors file needs a user of the first tenant without a privileged role")?;
        let owner = self.cast.other_plain_a.as_ref().unwrap_or(&self.cast.lead_a);
        if owner.alias == attacker.alias {
            return Err("the actors file needs two users in the first tenant".into());
        }
        let mut d = Draft::new();
        let held = self.obtain(&mut d, target, owner, Phase::Setup, 0)?;
        self.ready(&mut d, route, &held, owner, Phase::Setup)?;
        let before = self.snapshot(&mut d, &held, owner)?;
        self.act(&mut d, Phase::Attack, route, &held, attacker, owner, Amount::Smallest, refused(route))?;
        self.read_back(
            &mut d,
            &held,
            owner,
            Phase::Observe,
            &format!("{} reads it again", owner.alias),
            Expect::SameAs { kept: before },
        )?;
        self.act(&mut d, Phase::Control, route, &held, owner, owner, Amount::Smallest, Expect::Ok)?;
        Ok(d.steps)
    }

    // -------------------------------------------------------------- idempotent effect

    fn idempotent_effect(&self, plan: &mut Plan) {
        for route in self.routes().filter(|r| r.method == "POST") {
            let made = made(route, &self.b.routes, &self.b.resources);
            let Some(effect) = self.stores_key(route).or(made) else {
                if reads_key(route) || route.must_not_repeat {
                    self.skip(
                        plan,
                        IDEMPOTENT,
                        "sequential-retry",
                        route,
                        GapKind::NeedsBinding,
                        "the binding does not say what it creates",
                    );
                }
                continue;
            };
            if !is_keyed(route, effect, &self.b.resources) && !reads_key(route) && !route.must_not_repeat {
                self.skip(plan, IDEMPOTENT, "sequential-retry", route, GapKind::NeedsBinding,
                    format!("creates a {} and has no idempotency key, so the same request twice may create two. If it must not, set `must_not_repeat`", effect.name));
                continue;
            }
            if !reads_key(route) && self.stores_key(route).is_none() && !route.must_not_repeat {
                self.skip(
                    plan,
                    IDEMPOTENT,
                    "sequential-retry",
                    route,
                    GapKind::NotApplicable,
                    format!("looks for an existing {} before it creates one", effect.name),
                );
                continue;
            }
            let mut leads = vec![];
            if self.stores_key(route).is_some() && !reads_key(route) {
                let line = route
                    .queries
                    .iter()
                    .find(|q| q.resource == effect.name && (q.op.contains("reate") || q.op == "upsert"))
                    .map(|q| q.line)
                    .unwrap_or(route.line);
                leads.push(format!(
                    "{}:{line} stores `{}`, but the handler never reads an Idempotency-Key header",
                    route.file,
                    effect.idempotency_key.as_deref().unwrap_or("")
                ));
            }
            for (name, copies) in [("sequential-retry", None), ("concurrent-retry", Some(PARALLEL_RETRIES))] {
                self.record(
                    plan,
                    IDEMPOTENT,
                    name,
                    route,
                    copies.is_some(),
                    leads.clone(),
                    self.retry(route, effect, copies),
                );
            }
        }
    }

    fn retry(&self, route: &Route, effect: &Resource, copies: Option<usize>) -> Attempt<Vec<Step>> {
        let actor = &self.cast.lead_a;
        let has_key = reads_key(route) || self.stores_key(route).is_some();
        if copies.is_some() && !has_key {
            return Err("without a key, several rounds of the same request cannot be told apart".into());
        }
        let mut d = Draft::new();
        let parent = match self.target(route) {
            Some(target) => Some(self.obtain(&mut d, target, actor, Phase::Setup, 0)?),
            None => None,
        };
        if let Some(parent) = &parent {
            self.ready(&mut d, route, parent, actor, Phase::Setup)?;
        }
        let body = self.body(&mut d, route, actor, Amount::Smallest, parent.as_ref(), Phase::Setup, 1)?;
        let held: Vec<Held> = parent.iter().cloned().collect();
        let path = self.path(route, &held)?;

        // Where the effect can be counted: the parent's own list, or the full list.
        let nested = self.routes().find(|r| {
            r.method == "GET"
                && !r.is_detail()
                && !r.params.is_empty()
                && self.target(r) == self.target(route)
                && self.listed(r).is_some_and(|x| x.name == effect.name)
        });
        let mut only_rows = BTreeMap::new();
        let list = match (nested, self.list_route(&effect.name)) {
            (Some(r), _) => self.path(r, &held)?,
            (None, Some(r)) => {
                if let Some((h, link)) = held.first().and_then(|h| {
                    Some((h, effect.fields.iter().find(|f| f.references.as_deref() == Some(&h.resource))?))
                }) {
                    only_rows.insert(link.name.clone(), format!("{{{{{}.id}}}}", h.name));
                }
                r.path.clone()
            }
            _ if copies.is_none() => return Ok(self.retry_by_id(d, route, actor, &path, &body, has_key)),
            _ => {
                return Err(format!(
                    "no route lists {} records, so duplicates made by parallel requests could not be counted",
                    effect.name
                ));
            }
        };
        let count = |d: &mut Draft, phase, does: &str, keep: Option<&str>, expect| {
            let step = d.push(phase, does, actor, format!("GET {list}"), expect);
            step.keep_count = keep.map(str::to_string);
            step.only_rows = only_rows.clone();
        };
        let send = |d: &mut Draft, phase, does: String, label: &str, times, expect| {
            let headers = self.headers(route, label);
            let step = d.push(phase, does, actor, format!("POST {path}"), expect);
            step.headers = headers;
            step.json = Some(with_key(route, &body, label));
            step.times = times;
        };
        let (with_same, with_one) = if has_key { (" with the same key", " with one key") } else { ("", "") };

        count(&mut d, Phase::Setup, &format!("count the {} records", effect.name), Some("start"), Expect::Ok);
        match copies {
            None => {
                send(&mut d, Phase::Setup, format!("{} sends the request", actor.alias), "same", None, Expect::Ok);
                send(
                    &mut d,
                    Phase::Attack,
                    format!("{} sends it again{with_same}", actor.alias),
                    "same",
                    None,
                    Expect::Anything,
                );
            }
            Some(n) => {
                for round in 1..=PARALLEL_ROUNDS {
                    if round > 1 {
                        count(
                            &mut d,
                            Phase::Observe,
                            &format!("count again: {} more", round - 1),
                            None,
                            Expect::Count { base: "start".into(), plus: round - 1 },
                        );
                    }
                    let does = format!("{} sends {n} copies at once{with_one}, round {round}", actor.alias);
                    send(&mut d, Phase::Attack, does, &format!("round{round}"), Some(n), Expect::Anything);
                }
            }
        }
        let made = if copies.is_some() { PARALLEL_ROUNDS } else { 1 };
        count(
            &mut d,
            Phase::Observe,
            &format!("count again: {made} more"),
            None,
            Expect::Count { base: "start".into(), plus: made },
        );
        if !has_key {
            return Ok(d.steps); // A third copy would be refused as well, so there is nothing to compare with.
        }
        send(&mut d, Phase::Control, format!("{} sends it with a new key", actor.alias), "new", None, Expect::Ok);
        count(
            &mut d,
            Phase::Control,
            &format!("count again: {} more", made + 1),
            None,
            Expect::Count { base: "start".into(), plus: made + 1 },
        );
        Ok(d.steps)
    }

    /// Without a list to count, compare which record each answer names.
    #[allow(clippy::too_many_arguments)]
    fn retry_by_id(
        &self,
        mut d: Draft,
        route: &Route,
        actor: &Actor,
        path: &str,
        body: &Value,
        has_key: bool,
    ) -> Vec<Step> {
        let mut requests = vec![
            (Phase::Setup, "sends the request", "same", true, Expect::Ok),
            (Phase::Attack, "sends it again", "same", false, Expect::SameRecord { kept: "made".into() }),
        ];
        if has_key {
            requests.push((
                Phase::Control,
                "sends it with a new key",
                "new",
                false,
                Expect::OtherRecord { kept: "made".into() },
            ));
        }
        for (phase, does, label, keep, expect) in requests {
            let headers = self.headers(route, label);
            let step = d.push(phase, format!("{} {does}", actor.alias), actor, format!("POST {path}"), expect);
            step.headers = headers;
            step.json = Some(with_key(route, body, label));
            step.keep = keep.then(|| "made".into());
        }
        d.steps
    }

    // -------------------------------------------------------------- final states

    fn legal_transitions(&self, plan: &mut Plan) {
        for resource in &self.b.resources {
            let Some(status) = resource.status.as_ref() else { continue };
            let movers: Vec<&Route> = self
                .routes()
                .filter(|r| {
                    r.method != "GET"
                        && self.target(r) == Some(&resource.name)
                        && r.writes_status.iter().any(|w| w.resource == resource.name)
                })
                .collect();
            if status.final_states.is_empty() {
                for route in self.routes().filter(|r| r.method == "POST" && self.target(r) == Some(&resource.name)) {
                    self.skip(
                        plan,
                        TRANSITIONS,
                        "leave-final-state",
                        route,
                        GapKind::NeedsBinding,
                        format!("the binding names no final state for {}", resource.name),
                    );
                }
            }
            for state in &status.final_states {
                let Some(into) = movers
                    .iter()
                    .find(|r| r.writes_status.iter().any(|w| w.resource == resource.name && w.state == *state))
                else {
                    for out in &movers {
                        self.skip(
                            plan,
                            TRANSITIONS,
                            "leave-final-state",
                            out,
                            GapKind::NotEvaluated,
                            format!("no route the test users can call brings a {} to `{state}`", resource.name),
                        );
                    }
                    continue;
                };
                for out in &movers {
                    let only_same =
                        out.writes_status.iter().filter(|w| w.resource == resource.name).all(|w| w.state == *state);
                    if out.label() == into.label() || only_same {
                        continue;
                    }
                    let mut leads = vec![];
                    if !out.requires_status.iter().any(|s| s.resource == resource.name) {
                        let line = out
                            .queries
                            .iter()
                            .find(|q| out.creates.contains(&q.resource) && (q.op.contains("reate") || q.op == "upsert"))
                            .or(out.queries.iter().find(|q| {
                                q.resource == resource.name
                                    && out.updates.contains(&q.resource)
                                    && q.op.contains("update")
                            }))
                            .map(|q| q.line)
                            .unwrap_or(out.line);
                        leads.push(format!("{}:{line} acts without checking the current `{}`", out.file, status.field));
                    }
                    let detail = format!("(on {state} {})", resource.name);
                    self.record_as(
                        plan,
                        TRANSITIONS,
                        "leave-final-state",
                        out,
                        &detail,
                        false,
                        leads,
                        self.leave_final(resource, &status.field, state, into, out),
                    );
                }
            }
        }
    }

    fn leave_final(
        &self,
        resource: &Resource,
        field: &str,
        state: &str,
        into: &Route,
        out: &Route,
    ) -> Attempt<Vec<Step>> {
        let actor = &self.cast.lead_a;
        let mut d = Draft::new();
        let held = self.obtain(&mut d, &resource.name, actor, Phase::Setup, 0)?;
        self.ready(&mut d, into, &held, actor, Phase::Setup)?;
        self.act(&mut d, Phase::Setup, into, &held, actor, actor, Amount::Full, Expect::Ok)?;
        self.read_back(
            &mut d,
            &held,
            actor,
            Phase::Setup,
            &format!("it is now {state}"),
            Expect::Field { name: field.into(), value: state.into() },
        )?;
        let before = self.snapshot(&mut d, &held, actor)?;
        // An answer that changes nothing keeps the law, unless the route creates something on the side.
        let expect = if out.effects().next().is_none() { Expect::Answered } else { refused(out) };
        self.act(&mut d, Phase::Attack, out, &held, actor, actor, Amount::Full, expect)?;
        self.read_back(
            &mut d,
            &held,
            actor,
            Phase::Observe,
            &format!("{} reads it again", actor.alias),
            Expect::SameAs { kept: before },
        )?;
        let fresh = self.obtain(&mut d, &resource.name, actor, Phase::Control, 0)?;
        self.ready(&mut d, out, &fresh, actor, Phase::Control)?;
        self.act(&mut d, Phase::Control, out, &fresh, actor, actor, Amount::Full, Expect::Ok)?;
        Ok(d.steps)
    }
}

fn refused(route: &Route) -> Expect {
    Expect::Refused { accepting_is_enough: route.method == "POST" && route.effects().next().is_some() }
}

/// Whether `GET /holds/{{hold.id}}` is a request to the route `GET /holds/{hold}`.
fn sends_to(send: &str, route: &Route) -> bool {
    let Some((method, path)) = send.split_once(' ') else { return false };
    let (sent, known): (Vec<&str>, Vec<&str>) = (path.split('/').collect(), route.path.split('/').collect());
    let fits = |(s, k): (&&str, &&str)| s == k || k.starts_with('{') && s.starts_with("{{");
    method == route.method && sent.len() == known.len() && sent.iter().zip(&known).all(fits)
}

/// Whether the request itself carries a key that names it.
fn reads_key(route: &Route) -> bool {
    route.headers.iter().any(|h| h.contains("idempoten"))
        || route.body.iter().any(|f| snake(&f.name).contains("idempoten"))
}

/// Fills a key that travels in the body, also where the route does not insist on one.
fn with_key(route: &Route, body: &Value, label: &str) -> Value {
    let mut body = body.clone();
    let Some(fields) = body.as_object_mut() else { return body };
    for field in route.body.iter().filter(|f| snake(&f.name).contains("idempoten")) {
        let key = match field.kind {
            // `run` is 12 hex digits, so this is a valid UUID, and another one for each label.
            FieldType::Uuid => format!(
                "{:08x}-0000-4000-8000-{{{{run}}}}",
                label.bytes().fold(0u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()))
            ),
            _ => format!("pruv-{{{{run}}}}-{label}"),
        };
        fields.insert(field.name.clone(), json!(key));
    }
    body
}
