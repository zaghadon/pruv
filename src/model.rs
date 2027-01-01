//! The binding: the facts about one application that a law needs before it can
//! be checked. `pruv scan` writes it, a person corrects it, `pruv check` reads it.

use crate::scan::names::{names_model, snake};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const BINDING_VERSION: u32 = 1;

/// How a fact got into the binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    /// Stated in the source.
    Found,
    /// Worked out from names or patterns. Worth a human look.
    Inferred,
    /// Written into the binding by a person.
    Declared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stack {
    NextjsPrisma,
    LaravelEloquent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub version: u32,
    pub stack: Stack,
    pub tenant: Option<Tenant>,
    pub principal: Option<Principal>,
    pub login: Option<Login>,
    pub resources: Vec<Resource>,
    pub routes: Vec<Route>,
    /// Ways into the app that the scan saw but cannot turn into checks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_read: Vec<NotRead>,
    /// What the scan could not settle. Each one is a gap in what a run can show.
    #[serde(default)]
    pub questions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotRead {
    /// Such as `Livewire page`.
    pub kind: String,
    pub route: String,
    pub at: String,
}

/// Whose records are kept apart. When `model` is the user model itself, every
/// user is their own tenant.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tenant {
    pub model: String,
    pub key: String,
    pub basis: Basis,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Principal {
    pub model: String,
    /// The full class name, where the stack has classes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Roles that may act on records they do not own.
    #[serde(default)]
    pub privileged_roles: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Login {
    pub path: String,
    pub identifier: String,
    pub password: String,
    /// Anything else the sign-in request has to carry, such as a device name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resource {
    pub name: String,
    pub table: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ownership: Option<Ownership>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Columns of the unique index that holds the idempotency key. Empty when the schema has none.
    #[serde(skip)]
    pub key_index: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ownership {
    pub key: String,
    /// True when something shows that ownership restricts changes.
    pub restricts_changes: bool,
    pub basis: Basis,
    /// The policy, guard function or query that shows it.
    #[serde(default)]
    pub evidence: Vec<Guard>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guard {
    pub name: String,
    pub at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub field: String,
    pub states: Vec<String>,
    pub final_states: Vec<String>,
    /// The state a new record is created in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_as: Option<String>,
    pub basis: Basis,
}

/// Something a person can vouch for on a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Guarantee {
    /// Users of other tenants are turned away.
    Tenant,
    /// Users who neither own the record nor have a privileged role are turned away.
    Owner,
    /// A record in a final state is refused at the very moment of the write.
    Status,
    /// The same request sent again is recognised, also while the first one runs.
    Once,
}

/// What happens between a route's check of a status and its write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Timing {
    /// The statement that writes asks for the state, so nothing can come in between.
    InWrite,
    /// The record is locked from before the check until after the write.
    Locked,
    /// Another request can change the record in between.
    BeforeWrite,
    /// The scan cannot tell.
    Unclear,
    /// It asks for the state of another record instead, whose name this is.
    OfAnother(String),
    /// A person says that nothing can. The place is their reason.
    Vouched,
}

/// The check that decides in which states a route changes a record's status.
#[derive(Clone, Debug)]
pub struct StatusCheck {
    pub resource: String,
    /// The route goes on only in these states.
    pub accepts: Vec<String>,
    pub how: Timing,
    pub at: String,
    /// Another column that the same condition asks for.
    pub beside: Option<String>,
}

/// A comparison of a record's owner with the current user that turns others away.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnerCheck {
    pub resource: String,
    pub key: String,
    pub at: String,
    /// Every request meets it, and only the owner or a role gets past.
    pub firm: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    Int,
    Decimal,
    Text,
    Bool,
    Date,
    Json,
    Uuid,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: FieldType,
    /// Not nullable and without a default.
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Route {
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: usize,
    pub handler: String,
    pub signed_in: bool,
    /// Sign-in is asked of the web session, not of a token.
    #[serde(default, skip_serializing_if = "is_false")]
    pub by_session: bool,
    /// Only users with one of these roles get in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// The URL has to be signed by the app, so pruv cannot call it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_signature: bool,
    /// Set by hand: sending the same request twice must have one effect, even
    /// without an idempotency key.
    #[serde(default, skip_serializing_if = "is_false")]
    pub must_not_repeat: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<BodyField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub creates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deletes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes_status: Vec<StatusUse>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_status: Vec<StatusUse>,
    /// Guards that the scan cannot see and a person answers for, each with the
    /// reason: `tenant`, `owner`, `status` or `once`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vouch: BTreeMap<Guarantee, String>,
    // What follows is evidence for a proof. It is not written to the binding,
    // because a proof from an old scan would say nothing about today's source.
    /// How it makes sure of the state it needs before it writes another.
    #[serde(skip)]
    pub status_checks: Vec<StatusCheck>,
    /// It may write a status that the scan could not name.
    #[serde(skip)]
    pub status_unclear: bool,
    #[serde(skip)]
    pub owner_checks: Vec<OwnerCheck>,
    /// The same with the tenant in place of the owner.
    #[serde(skip)]
    pub tenant_checks: Vec<OwnerCheck>,
    /// A rule that may turn users away, in code the scan could not read.
    #[serde(skip)]
    pub unread_guard: Option<String>,
    /// Whether the key it stores was traced to the request.
    #[serde(skip)]
    pub stores_sent_key: bool,
    /// It takes some lock, so two requests may not be able to overlap.
    #[serde(skip)]
    pub takes_lock: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<Query>,
}

impl Route {
    pub fn label(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
    /// What the route creates, apart from records about the action such as an audit log.
    pub fn effects(&self) -> impl Iterator<Item = &String> {
        self.creates.iter().filter(|name| !snake(name).split('_').any(|w| SIDE_RECORDS.contains(&w)))
    }
    /// True when the path ends in a parameter, so the route addresses one record.
    pub fn is_detail(&self) -> bool {
        self.path.ends_with('}')
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub resource: Option<String>,
    /// The column the record is looked up by, when it is not the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BodyField {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: FieldType,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<String>,
    /// A value to send. Set it by hand when the generated one is rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusUse {
    pub resource: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Query {
    pub resource: String,
    pub op: String,
    pub line: usize,
    pub file: String,
    /// Whether the tenant key appears in the query. Absent when the scan cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names_tenant: Option<bool>,
    /// Looks for a record that already has the idempotency key.
    #[serde(skip)]
    pub by_key: bool,
    /// The tenant key is limited to the signed-in user's own value, and no row gets around that.
    #[serde(skip)]
    pub limited: bool,
}

impl Binding {
    pub fn resource(&self, name: &str) -> Option<&Resource> {
        self.resources.iter().find(|r| r.name == name)
    }

    /// True when there is no organisation: each user may see only their own records.
    pub fn users_are_tenants(&self) -> bool {
        self.tenant.as_ref().zip(self.principal.as_ref()).is_some_and(|(t, p)| t.model == p.model)
    }

    /// A resource belongs to a tenant if it carries the key, is the tenant, or hangs off something that does.
    ///
    /// Where each user is their own tenant only the key counts. A review may be
    /// public although the order it points at is not.
    pub fn is_tenant_owned(&self, name: &str) -> bool {
        if self.users_are_tenants() {
            return self.resource(name).is_some_and(|r| r.tenant_key.is_some());
        }
        self.tenant_owned(name, 0)
    }

    fn tenant_owned(&self, name: &str, depth: usize) -> bool {
        let Some(r) = self.resource(name) else { return false };
        if r.tenant_key.is_some() || self.tenant.as_ref().is_some_and(|t| t.model == name) {
            return true;
        }
        let user = self.principal.as_ref().map(|p| p.model.as_str());
        depth < 3
            && r.fields
                .iter()
                .filter_map(|f| f.references.as_deref())
                .any(|t| Some(t) != user && t != name && self.tenant_owned(t, depth + 1))
    }

    /// What a route creates with an idempotency key on it.
    pub fn stores_key(&self, route: &Route) -> Option<&Resource> {
        route.creates.iter().filter_map(|c| self.resource(c)).find(|r| r.idempotency_key.is_some())
    }
}

/// The resource a route without a trailing parameter lists or adds to: what the
/// route for one record names (`/desk/orders` next to `/desk/orders/{job}`), what
/// the end of the path names (`Payment` in `/invoices/{id}/payments`), or the
/// only kind of record it fetches many of.
pub fn listed<'r>(route: &Route, routes: &[Route], resources: &'r [Resource]) -> Option<&'r Resource> {
    let one = format!("{}/{{", route.path.trim_end_matches('/'));
    let sibling = routes
        .iter()
        .filter(|r| r.is_detail() && r.path.starts_with(&one) && !r.path[one.len()..].contains('/'))
        .find_map(|r| r.params.last()?.resource.as_deref());
    let last = route.path.rsplit('/').next()?;
    if let Some(name) = sibling {
        return resources.iter().find(|r| r.name == name);
    }
    let named = resources.iter().find(|r| names_model(last, &r.name) || last == r.table);
    named.or_else(|| {
        let mut many = route.queries.iter().filter(|q| FETCHES_MANY.contains(&q.op.as_str())).map(|q| &q.resource);
        let only = many.next().filter(|first| route.method == "GET" && many.all(|m| m == *first))?;
        resources.iter().find(|r| r.name == *only)
    })
}

const FETCHES_MANY: [&str; 6] = ["get", "all", "paginate", "simplePaginate", "cursorPaginate", "findMany"];

/// Test users. Kept apart from the binding because it holds (test) credentials.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Actors {
    #[serde(default)]
    pub note: String,
    pub actors: Vec<Actor>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Actor {
    pub alias: String,
    pub tenant: String,
    #[serde(default)]
    pub role: Option<String>,
    pub identifier: String,
    pub password: String,
}

/// Records kept about an action, as opposed to its effect.
const SIDE_RECORDS: [&str; 9] =
    ["log", "audit", "event", "activity", "history", "password", "token", "code", "notification"];

/// The resource a POST adds one of: what its path names, or the only thing it
/// creates besides records about the action.
pub fn made<'r>(route: &Route, routes: &[Route], resources: &'r [Resource]) -> Option<&'r Resource> {
    if route.method != "POST" {
        return None;
    }
    let named = listed(route, routes, resources).filter(|r| route.creates.contains(&r.name));
    named.or_else(|| {
        let mut effects = route.effects();
        match (effects.next(), effects.next()) {
            (Some(only), None) => resources.iter().find(|r| r.name == *only),
            _ => None,
        }
    })
}

/// Whether a route recognises a request it has seen before, by a key it reads
/// or stores, or because it looks for an existing `made` first.
pub fn is_keyed(route: &Route, made: &Resource, resources: &[Resource]) -> bool {
    let stores = |name: &String| resources.iter().any(|r| r.name == *name && r.idempotency_key.is_some());
    route.headers.iter().any(|h| h.contains("idempoten"))
        || route.creates.iter().any(stores)
        || route
            .queries
            .iter()
            .any(|q| q.resource == made.name && ["firstOrCreate", "createOrFirst", "upsert"].contains(&q.op.as_str()))
}
