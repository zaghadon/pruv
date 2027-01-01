//! Turns raw facts into a binding. Everything decided by convention, not read
//! from the source, is marked `inferred` and explained.

use super::facts::*;
use super::names::{names_model, snake};
use super::next::model_for;
use crate::model::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const TENANT_NAMES: [&str; 8] =
    ["organization", "organisation", "org", "team", "workspace", "tenant", "company", "account"];
const OWNER_KEYS: [&str; 10] = [
    "owner_id",
    "user_id",
    "customer_id",
    "member_id",
    "author_id",
    "creator_id",
    "created_by",
    "created_by_id",
    "owner",
    "owned_by",
];
/// Roles whose name alone says that they stand above ordinary users.
const HIGH_ROLES: [&str; 11] = [
    "admin",
    "administrator",
    "super_admin",
    "superadmin",
    "superuser",
    "root",
    "owner",
    "manager",
    "staff",
    "moderator",
    "operator",
];
/// Words for a state that something is still expected to happen to.
/// So does any word that ends in -ing.
const UNFINISHED: [&str; 8] = ["hold", "held", "open", "draft", "active", "review", "queued", "progress"];
/// Fields of a sign-in request that a fixed value cannot fill.
const ONE_TIME: [&str; 5] = ["otp", "code", "captcha", "ticket", "challenge"];

/// `intent` is a binding that a person has corrected. What it says about tenants,
/// owners and final states then stands, and only the rest is read from the source.
pub fn bind(stack: Stack, facts: Facts, intent: Option<&Binding>) -> Binding {
    let mut questions = facts.questions.clone();
    let principal = find_principal(&facts);
    let mut tenant = find_tenant(&facts, principal.as_deref());
    // Routes as far as their paths tell, enough to know what each one shows.
    let mut routes: Vec<Route> = facts.routes.iter().map(|r| outline(r, &facts)).collect();
    let mut resources: Vec<Resource> =
        facts.models.iter().map(|m| resource(m, tenant.as_ref(), principal.as_deref(), &facts)).collect();

    let access: Vec<Access> =
        facts.models.iter().map(|m| Access::of(m, principal.as_deref(), &facts, &routes, &resources)).collect();
    if tenant.is_none() {
        tenant = each_user_a_tenant(principal.as_deref(), &access);
        for (resource, access) in resources.iter_mut().zip(&access).filter(|_| tenant.is_some()) {
            resource.tenant_key = access.private_key();
        }
    }
    if let Some(intent) = intent {
        tenant = intent.tenant.clone();
        for resource in &mut resources {
            resource.tenant_key = intent.resource(&resource.name).and_then(|r| r.tenant_key.clone());
        }
    }
    ask_about_tenant(tenant.as_ref(), principal.as_deref(), &facts, &mut questions);

    let personal = tenant.as_ref().is_some_and(|t| Some(&t.model) == principal.as_ref());
    for (raw, route) in facts.routes.iter().zip(&mut routes) {
        fill(route, raw, &facts, personal, &resources);
    }
    for resource in &mut resources {
        finish_status(resource, &routes, &facts);
        if let Some(meant) = intent.and_then(|i| i.resource(&resource.name)) {
            keep_intent(resource, meant);
        }
    }
    for (raw, route) in facts.routes.iter().zip(&mut routes) {
        route.status_checks = status_checks(raw, route, &facts, &resources);
        for model in &facts.models {
            route.owner_checks.extend(weigh_checks(raw, model, &owner_keys(model, principal.as_deref()), &facts));
        }
        route.owner_checks.dedup();
        for (resource, model) in resources.iter().zip(&facts.models) {
            let Some(key) = &resource.tenant_key else { continue };
            let signs = (raw.tenant_guards.as_slice(), facts.tenant_signs.as_slice());
            route.tenant_checks.extend(firm_signs(raw, model, &[key], signs, &facts));
        }
        if let Some(meant) = intent.and_then(|i| i.routes.iter().find(|r| r.label() == route.label())) {
            route.params.clone_from(&meant.params);
            route.must_not_repeat = meant.must_not_repeat;
            route.vouch.clone_from(&meant.vouch);
        }
    }
    let privileged = privileged_roles(&facts, &resources, &routes, &mut questions);
    let login = find_login(&facts, &mut questions);

    ask_about_routes(&facts, &routes, &resources, &mut questions);
    for (resource, access) in resources.iter().zip(&access) {
        ask_about_resource(resource, access, tenant.is_none() || personal, &routes, &mut questions);
    }
    ask_about_not_read(&facts.not_read, &mut questions);
    questions.dedup();

    let class = principal.as_ref().and_then(|p| facts.models.iter().find(|m| m.name == *p)?.class.clone());
    Binding {
        version: BINDING_VERSION,
        stack,
        tenant,
        principal: match intent {
            Some(intent) => intent.principal.clone(),
            None => principal.map(|model| Principal { model, class, privileged_roles: privileged }),
        },
        login,
        resources,
        routes,
        not_read: facts.not_read,
        questions,
    }
}

pub fn find_principal(facts: &Facts) -> Option<String> {
    let named = facts.models.iter().find(|m| m.name == "User");
    let shaped = || {
        facts.models.iter().find(|m| {
            m.fields.iter().any(|f| f.name == "email") && m.fields.iter().any(|f| f.name.contains("password"))
        })
    };
    named.or_else(shaped).map(|m| m.name.clone())
}

// ------------------------------------------------------------------ tenants

fn find_tenant(facts: &Facts, principal: Option<&str>) -> Option<Tenant> {
    let mut carriers: BTreeMap<(String, String), usize> = BTreeMap::new();
    for model in &facts.models {
        for field in &model.fields {
            if let Some(target) =
                field.references.as_ref().filter(|t| Some(t.as_str()) != principal && **t != model.name)
            {
                *carriers.entry((target.clone(), field.name.clone())).or_default() += 1;
            }
        }
    }
    let named = |target: &str| TENANT_NAMES.contains(&snake(target).as_str());
    let on_user = |key: &str| {
        facts.models.iter().any(|m| Some(m.name.as_str()) == principal && m.fields.iter().any(|f| f.name == *key))
    };
    let score = |((target, key), count): &(&(String, String), &usize)| {
        **count + if named(target) { 10 } else { 0 } + if on_user(key) { 5 } else { 0 }
    };
    let best = carriers.iter().max_by_key(score)?;
    let ((model, key), count) = best;
    // One foreign key among many is just a relation. How many models have to
    // share it depends on what else speaks for it.
    let share = if named(model) { 1 } else { facts.models.len().div_ceil(if on_user(key) { 3 } else { 2 }).max(2) };
    (*count >= share).then(|| Tenant {
        model: model.clone(),
        key: key.clone(),
        basis: Basis::Inferred,
        why: format!("{count} of {} models carry a foreign key `{key}` to {model}", facts.models.len()),
    })
}

/// Which routes let only the owner at a model's records, and which let anyone.
struct Access {
    model: String,
    /// The owner key and the check that uses it, for each route that has one.
    checks: Vec<(String, Guard)>,
    /// Some route shows these records to their owner only.
    shown_to_owner: bool,
    /// Signed-in routes that reach these records without such a check.
    open: Vec<String>,
    /// A list of everyone's records, or a page that needs no sign-in, shows them.
    public: bool,
}

impl Access {
    fn of(
        model: &RawModel,
        principal: Option<&str>,
        facts: &Facts,
        routes: &[Route],
        resources: &[Resource],
    ) -> Access {
        let mut access =
            Access { model: model.name.clone(), checks: vec![], shown_to_owner: false, open: vec![], public: false };
        let keys = owner_keys(model, principal);
        if keys.is_empty() || Some(model.name.as_str()) == principal {
            return access;
        }
        for (raw, route) in facts.routes.iter().zip(routes) {
            let checks = owner_checks(raw, model, &keys, facts);
            let checked = !checks.is_empty();
            access.checks.extend(checks);
            let reads = route.method == "GET";
            if checked {
                access.shown_to_owner |= reads;
                continue;
            }
            let by_id = route.params.last().is_some_and(|p| p.resource.as_ref() == Some(&model.name));
            let lists = reads
                && route.params.is_empty()
                && listed(route, routes, resources).is_some_and(|r| r.name == model.name);
            let touches = raw.queries.iter().any(|q| q.model == model.name);
            // A route for staff may show everyone's records.
            if !(by_id || lists) || !touches || !route.roles.is_empty() {
                continue;
            }
            if raw.signed_in {
                access.open.push(route.label());
            }
            access.public |= reads && (lists || !raw.signed_in);
        }
        access
    }

    /// The owner key, if the code treats these records as private to their owner.
    fn private_key(&self) -> Option<String> {
        self.checks.first().filter(|_| self.shown_to_owner && !self.public).map(|(key, _)| key.clone())
    }
}

fn each_user_a_tenant(principal: Option<&str>, access: &[Access]) -> Option<Tenant> {
    let private: Vec<(&str, String)> =
        access.iter().filter_map(|a| Some((a.model.as_str(), a.private_key()?))).collect();
    let mut keys: Vec<&String> = private.iter().map(|(_, key)| key).collect();
    keys.sort_by_key(|k| std::cmp::Reverse(private.iter().filter(|(_, x)| x == *k).count()));
    let names: Vec<&str> = private.iter().map(|(name, _)| *name).collect();
    Some(Tenant {
        model: principal?.to_string(),
        key: keys.first()?.to_string(),
        basis: Basis::Inferred,
        why: format!("no organisation, and routes show {} only to the user they belong to", and(&names)),
    })
}

fn owner_keys<'m>(model: &'m RawModel, principal: Option<&str>) -> Vec<&'m str> {
    let fits = |k: &&&str| {
        model.fields.iter().any(|f| f.name == **k && (f.references.is_none() || f.references.as_deref() == principal))
    };
    OWNER_KEYS
        .iter()
        .filter(fits)
        .filter_map(|k| model.fields.iter().find(|f| f.name == *k))
        .map(|f| f.name.as_str())
        .collect()
}

/// The checks in one route that keep other users from a model's records.
fn owner_checks(raw: &RawRoute, model: &RawModel, keys: &[&str], facts: &Facts) -> Vec<(String, Guard)> {
    let mut found = vec![];
    let about = |subject: &str| model_for(subject, &facts.models).is_some_and(|m| m.name == model.name);
    let called = |s: &&OwnerSign| {
        raw.calls.iter().any(|c| *c == s.name || !c.contains("::") && s.name.rsplit("::").next() == Some(c))
            || s.name == raw.method && s.at.rsplit_once(':').is_some_and(|(file, _)| file == raw.file)
    };
    for sign in raw.owner_guards.iter().chain(facts.owner_signs.iter().filter(called)) {
        if about(&sign.subject) && keys.contains(&sign.key.as_str()) {
            found.push((sign.key.clone(), Guard { name: sign.name.clone(), at: sign.at.clone() }));
        }
    }
    for query in raw.queries.iter().filter(|q| q.model == model.name) {
        let key = query
            .owner_filters
            .iter()
            .find_map(|k| if k == "*user" { keys.first() } else { keys.iter().find(|x| *x == k) });
        if let Some(key) = key {
            found.push((
                key.to_string(),
                Guard { name: format!("{} {}", raw.method, raw.path), at: format!("{}:{}", query.file, query.line) },
            ));
        }
    }
    found
}

/// The comparisons that every request of a route meets, and that turn away
/// everyone they do not name.
fn firm_signs(
    raw: &RawRoute,
    model: &RawModel,
    keys: &[&str],
    (guards, signs): (&[OwnerSign], &[OwnerSign]),
    facts: &Facts,
) -> Vec<OwnerCheck> {
    let about = |subject: &str| model_for(subject, &facts.models).is_some_and(|m| m.name == model.name);
    let is_it = |s: &OwnerSign, g: &String| *g == s.name || !g.contains("::") && s.name.rsplit("::").next() == Some(g);
    let counts = |s: &&OwnerSign| {
        let (file, line) = s.at.rsplit_once(':').unwrap_or((&s.at, ""));
        let line: usize = line.parse().unwrap_or(0);
        // In the handler itself, and before it changes anything.
        let changed = |q: &RawQuery| matches!(q.op, Op::Update | Op::Delete) && q.file == file && q.line < line;
        let here = s.name == raw.method && file == raw.file && !raw.queries.iter().any(changed);
        match s.effect {
            Effect::Answers => raw.gates.iter().any(|(g, _)| is_it(s, g)),
            Effect::Returns => here,
            Effect::Throws => here || raw.sure_calls.contains(&s.name),
        }
    };
    // Each record of this model that the route loads without a limit needs the check.
    let limited =
        |q: &RawQuery| !q.mine.is_empty() || !q.unscoped && model.scopes.iter().any(|s| keys.contains(&s.as_str()));
    let loaded: BTreeSet<&String> = raw
        .queries
        .iter()
        .filter(|q| q.model == model.name && q.op != Op::Create && !q.on_loaded_record && !limited(q))
        .filter_map(|q| q.row.as_ref())
        .collect();
    let found: Vec<(&OwnerSign, Vec<&String>)> = guards
        .iter()
        .chain(signs.iter().filter(counts))
        .filter(|s| s.firm && about(&s.subject) && keys.contains(&s.key.as_str()))
        .map(|s| {
            let asked = raw.gates.iter().filter(|(g, _)| s.effect == Effect::Answers && is_it(s, g));
            (s, s.row.iter().chain(asked.filter_map(|(_, row)| row.as_ref())).collect())
        })
        .collect();
    let followed = found.iter().any(|(_, rows)| !rows.is_empty());
    let all = loaded.iter().all(|row| found.iter().any(|(_, rows)| rows.contains(row)));
    found
        .iter()
        .filter(|_| all || !followed && loaded.len() < 2)
        .map(|(s, _)| OwnerCheck { resource: model.name.clone(), key: s.key.clone(), at: s.at.clone(), firm: true })
        .collect()
}

/// The same checks for a proof, which can only rest on the firm ones.
fn weigh_checks(raw: &RawRoute, model: &RawModel, keys: &[&str], facts: &Facts) -> Vec<OwnerCheck> {
    let check = |key: &str, at: String, firm| OwnerCheck { resource: model.name.clone(), key: key.into(), at, firm };
    let mut found = firm_signs(raw, model, keys, (&raw.owner_guards, &facts.owner_signs), facts);
    // A filter counts if no lookup of these records goes without it.
    let lookups: Vec<&RawQuery> =
        raw.queries.iter().filter(|q| q.model == model.name && q.op != Op::Create && !q.on_loaded_record).collect();
    for key in keys {
        let by_owner =
            |q: &&RawQuery| q.owner_filters.iter().any(|f| f == "*user" || f == key) && !q.mine.is_empty() && !q.opaque;
        if let Some(first) = lookups.first().filter(|_| lookups.iter().all(by_owner)) {
            found.push(check(key, format!("{}:{}", first.file, first.line), true));
        }
    }
    for (key, guard) in owner_checks(raw, model, keys, facts) {
        if !found.iter().any(|f| f.key == key) {
            found.push(check(&key, guard.at, false));
        }
    }
    found
}

// ------------------------------------------------------------------ resources

fn resource(model: &RawModel, tenant: Option<&Tenant>, principal: Option<&str>, facts: &Facts) -> Resource {
    let has = |name: &str| model.fields.iter().any(|f| f.name == name);
    let ownership = (Some(model.name.as_str()) != principal).then(|| find_ownership(model, principal, facts)).flatten();
    let status = model.fields.iter().find(|f| is_status_field(&f.name)).map(|f| Status {
        field: f.name.clone(),
        states: model.states.clone(),
        final_states: vec![],
        starts_as: None,
        basis: Basis::Inferred,
    });
    Resource {
        name: model.name.clone(),
        table: model.table.clone(),
        at: model.at.clone(),
        tenant_key: tenant.filter(|t| has(&t.key)).map(|t| t.key.clone()),
        ownership,
        idempotency_key: model.fields.iter().map(|f| &f.name).find(|n| n.contains("idempoten")).cloned(),
        key_index: model.unique.iter().find(|i| i.iter().any(|c| c.contains("idempoten"))).cloned().unwrap_or_default(),
        status,
        fields: model.fields.clone(),
    }
}

fn find_ownership(model: &RawModel, principal: Option<&str>, facts: &Facts) -> Option<Ownership> {
    let keys = owner_keys(model, principal);
    let mut evidence: Vec<(String, Guard)> = vec![];
    for sign in &facts.owner_signs {
        let about_this = model_for(&sign.subject, &facts.models).is_some_and(|m| m.name == model.name)
            || snake(&sign.name).contains(&snake(&model.name));
        if about_this && keys.contains(&sign.key.as_str()) {
            evidence.push((sign.key.clone(), Guard { name: sign.name.clone(), at: sign.at.clone() }));
        }
    }
    for route in facts.routes.iter().filter(|r| r.method != "GET" && r.path.contains('{')) {
        evidence.extend(owner_checks(route, model, &keys, facts));
    }
    let key = evidence.first().map(|(k, _)| k.clone()).or(keys.first().map(|k| k.to_string()))?;
    let mut guards: Vec<Guard> = vec![];
    for (_, guard) in evidence.into_iter().filter(|(k, _)| *k == key) {
        if !guards.contains(&guard) {
            guards.push(guard);
        }
    }
    Some(Ownership {
        restricts_changes: !guards.is_empty(),
        basis: if guards.is_empty() { Basis::Inferred } else { Basis::Found },
        key,
        evidence: guards,
    })
}

/// A state is taken as final when some route puts a record into it, no route is
/// seen to accept a record that is in it, no other code moves it on, and its
/// name does not say otherwise.
fn finish_status(resource: &mut Resource, routes: &[Route], facts: &Facts) {
    let Some(status) = &mut resource.status else { return };
    let uses = |pick: fn(&Route) -> &Vec<StatusUse>| -> Vec<String> {
        let mut states: Vec<String> = vec![];
        for s in routes.iter().flat_map(pick).filter(|s| s.resource == resource.name) {
            if !states.contains(&s.state) {
                states.push(s.state.clone());
            }
        }
        states
    };
    let written = uses(|r| &r.writes_status);
    let accepted = uses(|r| &r.requires_status);
    let starts: BTreeSet<&String> = facts
        .routes
        .iter()
        .flat_map(|r| &r.status_starts)
        .filter(|s| s.subject == resource.name)
        .map(|s| &s.state)
        .collect();
    if let (Some(only), 1) = (starts.first(), starts.len()) {
        status.starts_as = Some(only.to_string());
    }
    for state in written.iter().chain(&accepted).chain(starts) {
        if !status.states.contains(state) {
            status.states.push(state.clone());
        }
    }
    let named = facts.models.iter().find(|m| m.name == resource.name).map(|m| &m.final_states);
    // Without a single guard there is no sign of a lifecycle to enforce.
    if let Some(named) = named.filter(|n| !n.is_empty()) {
        status.final_states.clone_from(named);
    } else if !accepted.is_empty() {
        let left = |s: &String| facts.left_states.iter().any(|l| l.subject == resource.name && l.state == *s);
        let unfinished = |s: &str| snake(s).split('_').any(|w| UNFINISHED.contains(&w) || w.ends_with("ing"));
        status.final_states =
            written.into_iter().filter(|s| !accepted.contains(s) && !left(s) && !unfinished(s)).collect();
    }
}

// ------------------------------------------------------------------ routes

fn outline(raw: &RawRoute, facts: &Facts) -> Route {
    Route {
        method: raw.method.clone(),
        path: raw.path.clone(),
        file: raw.file.clone(),
        line: raw.line,
        handler: raw.handler.clone(),
        signed_in: raw.signed_in,
        by_session: raw.signed_in && raw.by_session,
        roles: raw.roles.clone(),
        needs_signature: raw.needs_signature,
        must_not_repeat: false,
        vouch: BTreeMap::new(),
        status_checks: vec![],
        status_unclear: false,
        owner_checks: vec![],
        tenant_checks: vec![],
        unread_guard: raw.unread_guard.clone(),
        stores_sent_key: !raw.key_values.is_empty() && raw.key_values.iter().all(|k| *k),
        takes_lock: raw.may_lock || !raw.locks.is_empty(),
        params: path_params(raw, facts),
        body: vec![],
        headers: raw.headers.clone(),
        reads: vec![],
        creates: vec![],
        updates: vec![],
        deletes: vec![],
        writes_status: vec![],
        requires_status: vec![],
        guards: raw.calls.clone(),
        queries: raw
            .queries
            .iter()
            .map(|q| Query {
                resource: q.model.clone(),
                op: q.method.clone(),
                line: q.line,
                file: q.file.clone(),
                names_tenant: None,
                limited: false,
                by_key: q.filters.iter().any(|f| f.contains("idempoten")),
            })
            .collect(),
    }
}

fn fill(route: &mut Route, raw: &RawRoute, facts: &Facts, personal: bool, resources: &[Resource]) {
    let target = route.params.last().and_then(|p| p.resource.clone());
    let models = |op: Op| -> Vec<String> {
        let mut names: Vec<String> = vec![];
        for q in raw.queries.iter().filter(|q| q.op == op) {
            if !names.contains(&q.model) {
                names.push(q.model.clone());
            }
        }
        names
    };
    route.creates = models(Op::Create);
    route.reads = models(Op::Read);
    route.updates = models(Op::Update);
    route.deletes = models(Op::Delete);

    let statuses = |list: &[RawStatus]| -> Vec<StatusUse> {
        let mut out: Vec<StatusUse> = vec![];
        for s in list {
            let resource = model_for(&s.subject, &facts.models).map(|m| m.name.clone()).or(target.clone());
            if let Some(resource) = resource {
                let entry = StatusUse { resource, state: s.state.clone() };
                if !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
        out
    };
    // `update($request->validated())` with a `status` among the rules names no state.
    let takes_status = raw.body.iter().any(|b| is_status_field(&snake(&b.name))) && !route.updates.is_empty();
    route.status_unclear =
        raw.status_from_request || raw.status_unclear || takes_status && raw.status_writes.is_empty();
    route.writes_status = statuses(&raw.status_writes);
    route.requires_status = statuses(&raw.status_accepts);

    route.body = raw
        .body
        .iter()
        .map(|b| {
            // The column the field is most likely stored in: first on what the route creates, then on its target.
            let column = route
                .creates
                .iter()
                .chain(target.iter())
                .chain(route.updates.iter())
                .filter_map(|name| resources.iter().find(|r| r.name == *name))
                .find_map(|r| r.fields.iter().find(|f| f.name == snake(&b.name)));
            let by_name =
                snake(&b.name).strip_suffix("_id").and_then(|n| model_for(n, &facts.models)).map(|m| m.name.clone());
            BodyField {
                name: b.name.clone(),
                kind: b.kind.or(column.map(|c| c.kind)).unwrap_or(FieldType::Unknown),
                required: b.required.unwrap_or(column.is_none_or(|c| c.required) && raw.method == "POST"),
                references: b.references.clone().or(column.and_then(|c| c.references.clone())).or(by_name),
                example: b.values.first().or(column.and_then(|c| c.values.first())).map(|v| v.clone().into()),
                min: b.min,
                max: b.max,
            }
        })
        .collect();

    for (query, q) in route.queries.iter_mut().zip(&raw.queries) {
        let model = facts.models.iter().find(|m| m.name == q.model);
        let key = resources.iter().find(|r| r.name == q.model).and_then(|r| r.tenant_key.as_ref());
        let checked_later = personal && raw.owner_guards.iter().any(|g| g.subject == q.model);
        let scoped = |found: &dyn Fn(&RawModel) -> bool| !q.unscoped && model.is_some_and(found);
        query.limited = key
            .is_some_and(|key| q.mine.iter().any(|f| f == "*user" || f == key) || scoped(&|m| m.scopes.contains(key)));
        query.names_tenant = key.and_then(|key| {
            if scoped(&|m| m.scope_unread || m.scopes.contains(key))
                || q.filters.iter().any(|f| f == "*user" || f.contains(key))
            {
                Some(true)
            } else if q.opaque || q.op == Op::Create || q.on_loaded_record || checked_later {
                None
            } else {
                Some(false)
            }
        });
    }
}

/// Takes over what a person may have corrected about a resource.
fn keep_intent(resource: &mut Resource, meant: &Resource) {
    resource.idempotency_key.clone_from(&meant.idempotency_key);
    resource.ownership.clone_from(&meant.ownership);
    if let (Some(status), Some(meant)) = (&mut resource.status, &meant.status) {
        status.final_states.clone_from(&meant.final_states);
        // States the source no longer names still have a place in the model.
        for state in meant.states.iter().chain(&meant.final_states) {
            if !status.states.contains(state) {
                status.states.push(state.clone());
            }
        }
    }
}

/// For each record whose status a route writes, the check that decides whether it
/// may. A check that nothing can come behind counts alone: what another one saw
/// a moment earlier may no longer be true.
fn status_checks(raw: &RawRoute, route: &Route, facts: &Facts, resources: &[Resource]) -> Vec<StatusCheck> {
    let target = route.params.last().and_then(|p| p.resource.clone());
    let about = |subject: &str| model_for(subject, &facts.models).map(|m| m.name.clone()).or(target.clone());
    let mut found = vec![];
    for resource in resources {
        let Some(status) = &resource.status else { continue };
        let is_this = |subject: &str| about(subject).as_ref() == Some(&resource.name);
        let writes: Vec<&StateWrite> = raw.state_writes.iter().filter(|w| is_this(&w.subject)).collect();
        let (checks, others): (Vec<&StateCheck>, Vec<&StateCheck>) =
            raw.state_checks.iter().partition(|c| is_this(&c.subject));
        let mut note = |accepts: Vec<String>, how: Timing, check: &StateCheck| {
            let (at, beside) = (check.at.clone(), check.beside.clone());
            found.push(StatusCheck { resource: resource.name.clone(), accepts, how, at, beside });
        };
        if writes.is_empty() {
            continue;
        }
        if checks.is_empty() {
            // A parcel that arrives once closes its order once. Whether it does
            // is beyond the scan, but it is not the same as no check.
            if let Some(other) = others.iter().find(|c| writes.iter().all(|w| c.reaches(w))) {
                let how = Timing::OfAnother(about(&other.subject).unwrap_or(other.subject.clone()));
                note(vec![], how, other);
            }
            continue;
        }
        let holds = |c: &StateCheck, w: &StateWrite| match c.hold {
            Hold::InWrite => true,
            Hold::Locked(transaction) => w.transaction == Some(transaction),
            _ => false,
        };
        // The states that some of these checks let through.
        let accepted = |used: &[&StateCheck]| -> Vec<String> {
            let named = |refuses: bool| -> Vec<&String> {
                used.iter().filter(|c| c.refuses == refuses).flat_map(|c| &c.states).collect()
            };
            let (let_in, turned_away) = (named(false), named(true));
            let passes = |s: &&String| if let_in.is_empty() { !turned_away.contains(s) } else { let_in.contains(s) };
            status.states.iter().filter(passes).cloned().collect()
        };
        let firm: Vec<Vec<&StateCheck>> = writes
            .iter()
            .map(|w| checks.iter().filter(|c| c.decides(w) && holds(c, w)).copied().collect::<Vec<_>>())
            .collect();
        if firm.iter().all(|f| !f.is_empty()) {
            let passes: Vec<Vec<String>> = firm.iter().map(|f| accepted(f)).collect();
            let accepts = status.states.iter().filter(|s| passes.iter().any(|p| p.contains(s))).cloned().collect();
            let how = if firm[0][0].hold == Hold::InWrite { Timing::InWrite } else { Timing::Locked };
            note(accepts, how, firm[0][0]);
            continue;
        }
        let locked = raw.may_lock || raw.locks.iter().any(|(model, _)| *model == resource.name);
        let plain = |c: &&StateCheck| c.hold == Hold::Free && writes.iter().all(|w| c.decides(w));
        let how = if locked || !checks.iter().all(plain) { Timing::Unclear } else { Timing::BeforeWrite };
        note(accepted(&checks), how, checks[0]);
    }
    found
}

/// `/projects/{id}` names a Project because of the segment before it;
/// `/x/{invoice}` names an Invoice because of its own name.
fn path_params(raw: &RawRoute, facts: &Facts) -> Vec<Param> {
    let segments: Vec<&str> = raw.path.split('/').filter(|s| !s.is_empty()).collect();
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let name = s.strip_prefix('{')?.strip_suffix('}')?;
            let typed = raw.typed_params.iter().find(|(p, _)| p == name).map(|(_, m)| m.clone());
            let own = name.trim_end_matches("Id").trim_end_matches("_id");
            let by_segment = || {
                i.checked_sub(1).and_then(|j| {
                    facts
                        .models
                        .iter()
                        .find(|m| names_model(segments[j], &m.name) || names_model(segments[j], &m.table))
                })
            };
            let by_name = || facts.models.iter().find(|m| names_model(own, &m.name));
            let resource = typed.or_else(|| by_segment().or_else(by_name).map(|m| m.name.clone()));
            let by_route = raw.param_keys.iter().find(|(p, _)| p == name).map(|(_, k)| k.clone());
            let by_model = || facts.models.iter().find(|m| Some(&m.name) == resource.as_ref())?.route_key.clone();
            let key = by_route.or_else(by_model).filter(|k| k != "id");
            Some(Param { name: name.to_string(), resource, key })
        })
        .collect()
}

fn find_login(facts: &Facts, questions: &mut Vec<String>) -> Option<Login> {
    let found = facts.routes.iter().filter(|r| r.method == "POST" && !r.path.contains('{')).find_map(|r| {
        let path = r.path.to_lowercase();
        if !["login", "signin", "sign-in", "session", "token"].iter().any(|w| path.contains(w)) {
            return None;
        }
        let password = r.body.iter().find(|b| b.name.to_lowercase().contains("password"))?;
        let identifier = r
            .body
            .iter()
            .find(|b| ["email", "username", "login", "phone"].contains(&b.name.to_lowercase().as_str()))?;
        Some((r, identifier.name.clone(), password.name.clone()))
    });
    let Some((route, identifier, password)) = found else {
        questions.push(
            "No sign-in route that takes a password was found. Fill in `login`, or the checks cannot act as a user."
                .into(),
        );
        return None;
    };
    let mut fields = BTreeMap::new();
    for b in route.body.iter().filter(|b| b.required == Some(true) && b.name != identifier && b.name != password) {
        if snake(&b.name).split('_').any(|w| ONE_TIME.contains(&w)) {
            questions.push(format!("Sign-in also asks for `{}`, which pruv cannot make up. Set it in `login.fields` if test users have a fixed one.", b.name));
            continue;
        }
        let value = match (b.values.first(), b.kind) {
            (Some(v), _) => json!(v),
            (None, Some(FieldType::Int | FieldType::Decimal)) => json!(b.min.unwrap_or(1)),
            (None, Some(FieldType::Bool)) => json!(true),
            _ => json!("pruv"),
        };
        fields.insert(b.name.clone(), value);
    }
    Some(Login { path: route.path.clone(), identifier, password, fields })
}

// ------------------------------------------------------------------ roles

/// Roles that may act on records of others: they are let past an ownership
/// check, sit in a policy, have routes that show anyone's private records, or
/// say so by name. Other roles are only asked about.
fn privileged_roles(
    facts: &Facts,
    resources: &[Resource],
    routes: &[Route],
    questions: &mut Vec<String>,
) -> Vec<String> {
    let mut high: BTreeSet<String> = BTreeSet::new();
    let mut other: BTreeSet<String> = BTreeSet::new();
    let owner_signs: Vec<&OwnerSign> =
        facts.owner_signs.iter().chain(facts.routes.iter().flat_map(|r| &r.owner_guards)).collect();
    for sign in facts.role_signs.iter().filter(|s| !is_ordinary_role(&s.role)) {
        let next_to_owner = owner_signs
            .iter()
            .any(|o| o.name == sign.place && o.at.rsplit_once(':').is_some_and(|(f, _)| f == sign.file));
        let is_high = sign.in_policy || next_to_owner || HIGH_ROLES.contains(&snake(&sign.role).as_str());
        if is_high { &mut high } else { &mut other }.insert(sign.role.clone());
    }
    for route in routes.iter().filter(|r| !r.roles.is_empty()) {
        let private = |p: &Param| {
            p.resource.as_ref().is_some_and(|n| resources.iter().any(|r| r.name == *n && r.tenant_key.is_some()))
        };
        let unchecked = !route.guards.iter().any(|g| owner_signs.iter().any(|o| o.name == *g));
        for role in route.roles.iter().filter(|r| !is_ordinary_role(r)) {
            let is_high =
                HIGH_ROLES.contains(&snake(role).as_str()) || unchecked && route.params.last().is_some_and(private);
            if is_high { &mut high } else { &mut other }.insert(role.clone());
        }
    }
    other.retain(|r| !high.contains(r));
    if !other.is_empty() {
        let names: Vec<String> = other.iter().map(|r| format!("`{r}`")).collect();
        questions.push(format!(
            "The code treats the role{} {} apart, but nothing shows that {} may act on other users' records. If so, add {} to `principal.privileged_roles`.",
            if names.len() == 1 { "" } else { "s" },
            and(&names),
            if names.len() == 1 { "it" } else { "they" },
            if names.len() == 1 { "it" } else { "them" },
        ));
    }
    high.into_iter().collect()
}

// ------------------------------------------------------------------ questions

fn ask_about_tenant(tenant: Option<&Tenant>, principal: Option<&str>, facts: &Facts, questions: &mut Vec<String>) {
    let Some(tenant) = tenant else {
        questions.push(
            "No tenant found: no foreign key is shared by most models, and no route shows records only to the user they belong to. If the app keeps customers apart, fill in `tenant` and each resource's `tenant_key`.".into(),
        );
        return;
    };
    let user = facts.models.iter().find(|m| Some(m.name.as_str()) == principal);
    if let Some(user) = user.filter(|u| u.name != tenant.model && !u.fields.iter().any(|f| f.name == tenant.key)) {
        questions.push(format!(
            "{} has no `{}`, so users probably join a {} through another table. Check that each test user acts in one tenant only.",
            user.name, tenant.key, tenant.model
        ));
    }
}

fn ask_about_routes(facts: &Facts, routes: &[Route], resources: &[Resource], questions: &mut Vec<String>) {
    for r in routes {
        if r.signed_in && r.params.iter().any(|p| p.resource.is_none()) {
            questions.push(format!(
                "{}: could not tell which resource a path parameter names. Set it, or the route stays unchecked.",
                r.label()
            ));
        }
    }
    for (raw, r) in facts.routes.iter().zip(routes) {
        if raw.status_from_request {
            questions.push(format!(
                "{}: the new status comes from the request, so its transitions are not checked.",
                r.label()
            ));
        } else if raw.status_unclear {
            questions.push(format!(
                "{}: it sets a status the scan could not work out. List the possible ones in `writes_status`.",
                r.label()
            ));
        }
    }
    let writes: Vec<&Route> = routes.iter().filter(|r| r.signed_in && r.method != "GET").collect();
    let silent: Vec<String> = writes
        .iter()
        .filter(|r| r.creates.is_empty() && r.updates.is_empty() && r.deletes.is_empty())
        .map(|r| r.label())
        .collect();
    if !silent.is_empty() {
        questions.push(format!(
            "{} of {} signed-in routes that change something show no effect on a record: {}. If one creates, changes or deletes a record, add it to the route, or the laws about effects skip it.",
            silent.len(),
            writes.len(),
            some(&silent, 6)
        ));
    }
    let repeatable: Vec<String> = routes
        .iter()
        .filter(|r| r.signed_in)
        .filter_map(|r| Some((r, made(r, routes, resources)?)))
        .filter(|(r, made)| !is_keyed(r, made, resources))
        .map(|(r, made)| format!("{} ({})", r.label(), made.name))
        .collect();
    if !repeatable.is_empty() {
        questions.push(format!(
            "No idempotency key is read or stored by {}. A request sent again after a timeout may take effect twice. Where it must not, set `must_not_repeat` on the route to have that checked.",
            some(&repeatable, 6)
        ));
    }
}

fn ask_about_resource(r: &Resource, access: &Access, by_user: bool, routes: &[Route], questions: &mut Vec<String>) {
    let reaches = |x: &&Route| {
        x.signed_in && x.method != "GET" && x.params.last().is_some_and(|p| p.resource.as_ref() == Some(&r.name))
    };
    if by_user && !access.open.is_empty() {
        let key = r.tenant_key.as_deref().or(r.ownership.as_ref().map(|o| o.key.as_str())).unwrap_or("user_id");
        let next = if r.tenant_key.is_some() {
            "pruv will check whether another user gets through.".to_string()
        } else {
            format!(
                "If a {} is private to that user, this is a leak: set `tenant_key` on it, and `tenant` to the user model, to have it checked.",
                r.name
            )
        };
        questions.push(format!(
            "{} has `{key}`, but the scan found no check of it in {}. {next}",
            r.name,
            some(&access.open, 6)
        ));
    } else if let Some(o) =
        r.ownership.as_ref().filter(|o| !o.restricts_changes && r.tenant_key.as_ref() != Some(&o.key))
        && routes.iter().filter(reaches).any(|x| x.is_detail())
    {
        questions.push(format!(
                "{} has `{}`, but the scan found nothing that limits changes to that user. If only the owner may change it, set `ownership.restricts_changes` to true.",
                r.name, o.key
            ));
    }
    let Some(s) = &r.status else { return };
    if !s.final_states.is_empty() {
        questions.push(format!(
            "{}: treating {} as final. Confirm in `status.final_states`.",
            r.name,
            s.final_states.join(", ")
        ));
    } else if routes.iter().any(|x| reaches(&x)) {
        questions.push(format!(
            "{} has a `{}`, but the scan did not find which states are final, so no transition is checked. If some are, list them in `status.final_states` and the routes that write them in `writes_status`.",
            r.name, s.field
        ));
    }
}

fn ask_about_not_read(not_read: &[NotRead], questions: &mut Vec<String>) {
    let mut kinds: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for n in not_read.iter().filter(|n| n.kind != "Static page") {
        kinds.entry(&n.kind).or_default().push(n.route.clone());
    }
    for (kind, routes) in kinds {
        let why = match kind {
            "Livewire page" => "What these pages show and change goes through Livewire, which pruv does not check yet",
            _ => "pruv does not read these yet",
        };
        questions.push(format!(
            "Not covered, {} × {kind}: {}. {why}. `not_read` lists them all.",
            routes.len(),
            some(&routes, 4)
        ));
    }
}

/// `a, b and c`
fn and<T: AsRef<str>>(names: &[T]) -> String {
    match names {
        [] => String::new(),
        [only] => only.as_ref().to_string(),
        [first @ .., last] => {
            format!("{} and {}", first.iter().map(|n| n.as_ref()).collect::<Vec<_>>().join(", "), last.as_ref())
        }
    }
}

/// The first few, and how many more there are.
fn some(names: &[String], most: usize) -> String {
    if names.len() <= most + 1 {
        return and(names);
    }
    format!("{} and {} more", names[..most].join(", "), names.len() - most)
}
