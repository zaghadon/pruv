//! What a stack-specific scanner reports, before any inference.

use crate::model::{Field, FieldType, NotRead};

#[derive(Default)]
pub struct Facts {
    pub models: Vec<RawModel>,
    pub routes: Vec<RawRoute>,
    /// Places that compare a record's key with the current user's id.
    pub owner_signs: Vec<OwnerSign>,
    /// Places that compare a record's key with another value of the current user's, such as their team.
    pub tenant_signs: Vec<OwnerSign>,
    /// Places that compare the user's role with a fixed one.
    pub role_signs: Vec<RoleSign>,
    pub not_read: Vec<NotRead>,
    /// States that some code, reached by a route or not, moves a record out of.
    pub left_states: Vec<RawStatus>,
    pub questions: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RoleSign {
    pub role: String,
    /// The method or function that holds the comparison.
    pub place: String,
    pub file: String,
    /// The comparison is part of an authorization rule.
    pub in_policy: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RawModel {
    pub name: String,
    /// The full class name, where the stack has classes.
    pub class: Option<String>,
    pub table: String,
    pub at: String,
    pub fields: Vec<Field>,
    /// States named by an enum or by constants on the model.
    pub states: Vec<String>,
    /// Those that the code itself calls final, as in `$status->isFinal()`.
    pub final_states: Vec<String>,
    /// Columns that the model itself limits to the signed-in user's value, in every query.
    pub scopes: Vec<String>,
    /// It limits its own queries in some way that the scan could not follow.
    pub scope_unread: bool,
    /// The column that stands for the record in a URL, when it is not the id.
    pub route_key: Option<String>,
    /// Columns of each unique index.
    pub unique: Vec<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct OwnerSign {
    /// The variable or model the key was read from.
    pub subject: String,
    pub key: String,
    /// The policy method or function that holds the comparison.
    pub name: String,
    pub at: String,
    /// It always runs, and nobody else gets past it, except by role.
    pub firm: bool,
    pub effect: Effect,
    /// The record whose key is compared, where the scan follows records.
    pub row: Option<String>,
}

/// What a comparison does with a user it does not like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Says no, which its caller may ignore.
    Answers,
    /// Ends the function around it.
    Returns,
    /// Ends the request.
    Throws,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read,
    Create,
    Update,
    Delete,
}

#[derive(Clone, Debug)]
pub struct RawQuery {
    pub model: String,
    pub op: Op,
    pub method: String,
    pub file: String,
    pub line: usize,
    /// Snake-cased names of the columns the query filters on.
    pub filters: Vec<String>,
    /// Filters whose value is the current user's id.
    pub owner_filters: Vec<String>,
    /// The filter is a variable the scan did not follow.
    pub opaque: bool,
    /// The record was looked up earlier, so its own filter says nothing.
    pub on_loaded_record: bool,
    /// Filters whose value was traced to the signed-in user, and that every row has to pass.
    pub mine: Vec<String>,
    /// It asks to skip the limits that the model puts on itself.
    pub unscoped: bool,
    /// The one record it is about, as far as the scan can tell them apart.
    pub row: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RawBody {
    pub name: String,
    pub kind: Option<FieldType>,
    pub required: Option<bool>,
    pub values: Vec<String>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub references: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RawStatus {
    /// Variable or model that holds the status.
    pub subject: String,
    pub state: String,
}

/// What keeps a record as it is between a check of its status and the write.
/// Transactions are told apart by the node that opens them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// The statement that writes asks for the state.
    InWrite,
    /// The record was read under a lock, in this transaction.
    Locked(usize),
    /// Nothing, as far as the scan saw.
    Free,
    /// Something might, but the scan cannot tell.
    Unclear,
}

/// A file and a place in it.
pub type Spot = (String, usize);
/// A file and a part of it.
pub type Part = (String, std::ops::Range<usize>);

/// A check of a record's status that decides whether the route goes on.
#[derive(Clone, Debug)]
pub struct StateCheck {
    pub subject: String,
    pub states: Vec<String>,
    /// These states are turned away. Otherwise only they are let through.
    pub refuses: bool,
    pub hold: Hold,
    /// It only decides about what happens in each of these parts: the body of an
    /// `if`, or the function that it leaves.
    pub covers: Vec<Part>,
    /// What runs when the record is turned away.
    pub refused: Option<Part>,
    /// Which record is checked, as far as the scan can tell them apart.
    pub row: Option<String>,
    /// The statement that asks, for a check that is part of a query.
    pub query: usize,
    /// Where the check is, and the calls that lead to it.
    pub trail: Vec<Spot>,
    /// Another column that the same condition asks for.
    pub beside: Option<String>,
    pub at: String,
}

impl StateCheck {
    /// Whether the write is only reached by records that this check lets through.
    pub fn decides(&self, write: &StateWrite) -> bool {
        let inside = |(file, part): &Part| write.trail.iter().any(|(f, at)| f == file && part.contains(at));
        if self.hold == Hold::InWrite {
            return write.asks && write.query == self.query;
        }
        self.reaches(write) && self.row.is_some() && self.row == write.row && !self.refused.as_ref().is_some_and(inside)
    }

    /// The same for a write to any record.
    pub fn reaches(&self, write: &StateWrite) -> bool {
        let inside = |(file, part): &Part| write.trail.iter().any(|(f, at)| f == file && part.contains(at));
        self.covers.iter().all(inside) && comes_before(&self.trail, &write.trail)
    }
}

/// Whether one place runs before another, going by where their paths part.
fn comes_before(first: &[Spot], then: &[Spot]) -> bool {
    first.iter().zip(then).find(|(a, b)| a != b).is_some_and(|((f, a), (g, b))| f == g && a < b)
}

#[derive(Clone, Debug)]
pub struct StateWrite {
    pub subject: String,
    /// The statement also asks for the state it expects.
    pub asks: bool,
    pub transaction: Option<usize>,
    /// Which record is written, as far as the scan can tell them apart.
    pub row: Option<String>,
    /// The statement that writes.
    pub query: usize,
    /// Where the write is, and the calls that lead to it.
    pub trail: Vec<Spot>,
}

/// The functions of a route that were read so far.
#[derive(Default)]
pub struct Visited {
    seen: std::collections::HashSet<(usize, String)>,
    /// Those that check or write a status.
    stateful: std::collections::HashSet<usize>,
    /// Those being read, and those of them that call themselves.
    open: Vec<usize>,
    recursive: std::collections::HashSet<usize>,
    again: usize,
}

/// How many calls are read again at most.
const MOST_AGAIN: usize = 2000;

impl Visited {
    /// Reads a function once for each set of fixed arguments. One that checks or
    /// writes a status is read again for each call, because what was checked
    /// before one call may not be before the next.
    pub fn read(
        &mut self,
        function: usize,
        given: &str,
        route: &mut RawRoute,
        read: &mut dyn FnMut(&mut Visited, &mut RawRoute),
    ) {
        if self.open.contains(&function) {
            self.recursive.insert(function);
            return;
        }
        self.open.push(function);
        if self.seen.insert((function, given.to_string())) {
            let before = (route.state_checks.len(), route.state_writes.len());
            read(self, route);
            if before != (route.state_checks.len(), route.state_writes.len()) {
                self.stateful.insert(function);
            }
        } else if self.stateful.contains(&function) && self.again < MOST_AGAIN {
            self.again += 1;
            let mut again = RawRoute { locks: route.locks.clone(), ..Default::default() };
            read(self, &mut again);
            route.state_checks.extend(again.state_checks);
            route.state_writes.extend(again.state_writes);
            route.locks = again.locks;
        } else {
            route.status_unclear |= self.stateful.contains(&function);
        }
        self.open.pop();
        // What it writes when it calls itself was not read.
        route.status_unclear |= self.recursive.remove(&function) && self.stateful.contains(&function);
    }
}

#[derive(Clone, Debug, Default)]
pub struct RawRoute {
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: usize,
    pub handler: String,
    pub signed_in: bool,
    /// Sign-in is asked of the web session, not of a token.
    pub by_session: bool,
    /// Only users with one of these roles get in.
    pub roles: Vec<String>,
    pub needs_signature: bool,
    /// Parameters looked up by a column other than the id: `{post:slug}`.
    pub param_keys: Vec<(String, String)>,
    /// Checks that turn a request away unless the user owns the record.
    /// `subject` is a model name here.
    pub owner_guards: Vec<OwnerSign>,
    /// Parameters whose model is stated in the code, such as Laravel route binding.
    pub typed_params: Vec<(String, String)>,
    pub body: Vec<RawBody>,
    pub headers: Vec<String>,
    pub queries: Vec<RawQuery>,
    pub status_writes: Vec<RawStatus>,
    pub status_accepts: Vec<RawStatus>,
    /// The status a new record is created with.
    pub status_starts: Vec<RawStatus>,
    /// The status is set from the request, so its target is not known.
    pub status_from_request: bool,
    /// The status is set to something the scan did not follow.
    pub status_unclear: bool,
    /// Functions and abilities the handler calls.
    pub calls: Vec<String>,
    /// Those whose answer turns the request away, each time, and the record they are asked about.
    pub gates: Vec<(String, Option<String>)>,
    /// Those that are called each time.
    pub sure_calls: Vec<String>,
    /// Like `owner_guards`, for another value of the user's.
    pub tenant_guards: Vec<OwnerSign>,
    /// A rule that can turn the request away, and that the scan could not read.
    pub unread_guard: Option<String>,
    /// Whether the key column is filled with the key of the request, each time it is filled.
    pub key_values: Vec<bool>,
    pub state_checks: Vec<StateCheck>,
    pub state_writes: Vec<StateWrite>,
    /// Models whose rows are locked, and in which transaction.
    pub locks: Vec<(String, Option<usize>)>,
    /// A lock, raw SQL or version column that the scan does not follow.
    pub may_lock: bool,
}

impl RawRoute {
    pub fn add_body(&mut self, field: RawBody) {
        match self.body.iter_mut().find(|b| b.name == field.name) {
            None => self.body.push(field),
            Some(known) => {
                known.kind = known.kind.or(field.kind);
                known.required = known.required.or(field.required);
                known.min = known.min.or(field.min);
                known.max = known.max.or(field.max);
                known.references = known.references.take().or(field.references);
                if known.values.is_empty() {
                    known.values = field.values;
                }
            }
        }
    }

    pub fn add_header(&mut self, name: &str) {
        const PLUMBING: [&str; 8] =
            ["authorization", "content-type", "accept", "cookie", "user-agent", "host", "origin", "referer"];
        let name = name.to_lowercase();
        if !PLUMBING.contains(&name.as_str()) && !name.starts_with("x-forwarded") && !self.headers.contains(&name) {
            self.headers.push(name);
        }
    }

    pub fn add_call(&mut self, name: &str) {
        if !self.calls.iter().any(|c| c == name) {
            self.calls.push(name.to_string());
        }
    }
}

/// Whether an expression is about the role of a user, such as `$user->isAdmin()`.
pub fn is_about_role(text: &str) -> bool {
    let text = text.to_lowercase();
    ["role", "admin", "manager", "staff", "moderator", "superuser"].iter().any(|w| text.contains(w))
}

/// Whether an expression gives the idempotency key of the request. `keys` are
/// variables that are known to hold it.
pub fn is_request_key(text: &str, keys: &std::collections::HashSet<String>) -> bool {
    // `header('Idempotency-Key') ?? Str::uuid()` is the request's key when it has one.
    let text = text.split("??").next().unwrap_or("").split("||").next().unwrap_or("").trim();
    let lower = text.to_lowercase();
    if ["uuid", "ulid", "random", "uniqid", "nanoid", "cuid", "now(", "time("].iter().any(|g| lower.contains(g)) {
        return false;
    }
    let words = || text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
    let is_plain = text.trim_start_matches('$').chars().all(|c| c.is_alphanumeric() || c == '_');
    words().any(|w| keys.contains(w)) || !is_plain && lower.contains("idempoten")
}

pub fn is_status_field(name: &str) -> bool {
    matches!(name, "status" | "state")
}

/// Roles that mark an ordinary user. A comparison with one of these does not
/// make it privileged.
pub fn is_ordinary_role(role: &str) -> bool {
    matches!(role.to_lowercase().as_str(), "member" | "user" | "viewer" | "guest" | "customer" | "basic")
}
