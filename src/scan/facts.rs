//! What a stack-specific scanner reports, before any inference.

use crate::model::{Field, FieldType, NotRead};

#[derive(Default)]
pub struct Facts {
    pub models: Vec<RawModel>,
    pub routes: Vec<RawRoute>,
    /// Places that compare a record's key with the current user's id.
    pub owner_signs: Vec<OwnerSign>,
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
    /// The model adds its tenant predicate to every query by itself.
    pub scopes_itself: bool,
    /// The column that stands for the record in a URL, when it is not the id.
    pub route_key: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OwnerSign {
    /// The variable or model the key was read from.
    pub subject: String,
    pub key: String,
    /// The policy method or function that holds the comparison.
    pub name: String,
    pub at: String,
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

pub fn is_status_field(name: &str) -> bool {
    matches!(name, "status" | "state")
}

/// Roles that mark an ordinary user. A comparison with one of these does not
/// make it privileged.
pub fn is_ordinary_role(role: &str) -> bool {
    matches!(role.to_lowercase().as_str(), "member" | "user" | "viewer" | "guest" | "customer" | "basic")
}
