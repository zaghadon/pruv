//! What a request handler does: the records it reaches, the states it asks for
//! and writes, and the checks that turn a request away. Follows the
//! application's own code through injected services and actions. A call on
//! something unknown is not followed, and never guessed at by its name.

use super::index::*;
use super::php::*;
use crate::model::FieldType;
use crate::scan::facts::*;
use crate::scan::names::snake;
use crate::scan::syntax::*;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

pub const MAX_CALL_DEPTH: usize = 12;
/// Builder calls that keep the query going. Anything else unknown ends it.
const BUILDER_PREFIXES: [&str; 12] = [
    "where",
    "orWhere",
    "with",
    "order",
    "group",
    "having",
    "join",
    "leftJoin",
    "select",
    "lock",
    "shared",
    "withoutGlobalScope",
];
const BUILDER_NAMES: [&str; 26] = [
    "query",
    "newQuery",
    "latest",
    "oldest",
    "limit",
    "take",
    "skip",
    "offset",
    "forPage",
    "has",
    "doesntHave",
    "orHas",
    "when",
    "unless",
    "tap",
    "distinct",
    "onlyTrashed",
    "inRandomOrder",
    "reorder",
    "from",
    "union",
    "on",
    "useWritePdo",
    "toBase",
    "getQuery",
    "newModelQuery",
];
/// Calls on a loaded record that give the same record back.
const SAME_RECORD: [&str; 14] = [
    "refresh",
    "fresh",
    "load",
    "loadMissing",
    "loadCount",
    "fill",
    "forceFill",
    "setAttribute",
    "makeHidden",
    "makeVisible",
    "append",
    "setRelation",
    "withoutRelations",
    "unsetRelation",
];
const FINDS_ONE: [&str; 9] =
    ["find", "findOrFail", "first", "firstOrFail", "sole", "findOr", "firstOr", "findOrNew", "firstWhere"];

/// Variables that hold the signed-in user, unless they were set to something else.
const USERS: [&str; 3] = ["user", "currentUser", "authUser"];

/// One function being read.
#[derive(Clone)]
pub struct Frame<'a> {
    pub source: &'a Source,
    /// The class `$this` belongs to, which may inherit the method.
    pub this: String,
    pub scope: Scope,
    pub depth: usize,
    /// The function itself.
    pub function: Node<'a>,
    /// What the caller does with the returned value, if it turns the request away for it.
    pub returned: Option<Turned>,
    pub hold: Holding,
}

/// How an expression turns the request away.
#[derive(Clone)]
pub struct Turned {
    /// The value that does.
    pub when: bool,
    /// Only what is in each of these parts is stopped. None: all that follows.
    pub parts: Vec<Part>,
    /// What still runs on the way out.
    pub refused: Option<Part>,
    /// Nobody gets past it in another way, except by role.
    pub by_role: bool,
    /// The same, except by another condition on the status.
    pub by_status: bool,
}

/// A value that a variable was given.
#[derive(Clone)]
struct Given {
    /// Where in the file it has it.
    from: usize,
    /// Which record it is, or belongs to.
    row: String,
    /// The transaction in which it was read under a lock.
    locked: Option<usize>,
}

/// What a function's callers hold on to while it runs.
#[derive(Clone, Default)]
pub struct Holding {
    /// The transaction it runs in.
    transaction: Option<usize>,
    /// Transactions opened and closed by hand, and where.
    begun: Vec<(usize, Option<usize>)>,
    /// What each variable holds, in the order it was given.
    given: HashMap<String, Vec<Given>>,
    /// Variables that hold a value of the signed-in user's, such as their team.
    mine: HashSet<String>,
    /// Variables that hold the request's idempotency key.
    keys: HashSet<String>,
    /// Variables called `$user` that were set to something the scan did not follow.
    strangers: HashSet<String>,
    /// The function is only called under some condition, other than a role.
    sometimes: bool,
    /// The innermost parts of the callers that may be skipped, such as the body
    /// of an `if`. These count roles too: final states bind everyone.
    within: Vec<Part>,
    /// The `try` bodies of the callers that swallow what is thrown.
    caught: Vec<Part>,
    /// Leaving the function leaves the request.
    last: bool,
    /// A caller may have answered with a record before it got here.
    answered: bool,
    /// The calls that led here.
    trail: Vec<Spot>,
}

/// A call chain read as database queries.
#[derive(Default)]
struct Reading<'a> {
    queries: Vec<RawQuery>,
    /// Status values handed to a create or an update.
    writes: Vec<(Op, String, Node<'a>)>,
    /// Status values a changed or loaded record had to have, and whether the
    /// statement that asks is the one that writes.
    asks: Vec<(String, Node<'a>, bool)>,
    /// Conditions on the status that are not a plain list of states.
    asks_unclear: Vec<String>,
    /// Models read under a lock.
    locks: Vec<String>,
    /// Set when the chain ends with one record.
    result: Option<Held>,
    /// The record that a write goes to.
    written: Option<String>,
}

impl<'a> Index<'a> {
    // -------------------------------------------------------------- what expressions hold

    fn eval(&self, f: &Frame<'a>, node: Node<'a>) -> Option<Held> {
        let source = f.source;
        let node = bare(node);
        match node.kind() {
            "variable_name" => match source.s(node).trim_start_matches('$') {
                "this" => self.this(f),
                name => f
                    .scope
                    .get(name)
                    .cloned()
                    .or_else(|| (USERS.contains(&name) && !f.hold.strangers.contains(name)).then_some(Held::Me)),
            },
            "clone_expression" => children(node).first().and_then(|n| self.eval(f, *n)),
            "object_creation_expression" => self.class_held(f, source.s(*children(node).first()?), node),
            "function_call_expression" => {
                let args = arguments(node);
                match source.s(field(node, "function")?) {
                    "app" | "resolve" | "make" => self.class_held(f, class_text(source, *args.first()?)?, node),
                    "tap" => self.eval(f, *args.first()?),
                    _ => None,
                }
            }
            _ if is_property(node) => {
                let (object, name) = property(source, node)?;
                match self.eval(f, object) {
                    Some(Held::Object(class)) => self.property_type(&class, &name),
                    Some(held) => {
                        let model = self.model_name(&held)?;
                        self.relation(&model, &name).filter(|r| !r.many).map(|r| Held::Model(r.model))
                    }
                    None => None,
                }
                .or_else(|| self.values(f, node))
            }
            _ if is_member_call(node) || node.kind() == "scoped_call_expression" => {
                let name = source.s(field(node, "name")?);
                if name == "user" && self.asks_for_user(f, node) {
                    return Some(Held::Me);
                }
                if name == "route" {
                    let wanted = snake(&string(source, *arguments(node).first()?)?);
                    return f.scope.iter().find(|(v, _)| snake(v) == wanted).map(|(_, held)| held.clone());
                }
                if let Some(found) = self.read_queries(f, node).result {
                    return Some(found);
                }
                if let Some((class, name)) = self.receiver(f, node) {
                    let method = self.method(&class, &name)?;
                    let written = method.source.s(field(method.node, "return_type")?);
                    return match written.trim_start_matches('?') {
                        "self" | "static" => self.held_by_class(&class),
                        _ => self.typed(method.source, written),
                    };
                }
                // DB::transaction(function () { ... return $order; })
                let body = arguments(node)
                    .into_iter()
                    .find(|a| matches!(a.kind(), "anonymous_function" | "arrow_function"))?;
                self.eval(f, returned_value(body)?)
            }
            _ => self.values(f, node),
        }
    }

    fn this(&self, f: &Frame) -> Option<Held> {
        self.held_by_class(&f.this)
    }

    fn held_by_class(&self, class: &str) -> Option<Held> {
        self.classes.contains_key(class).then(|| match self.model_of_class(class) {
            Some(model) => Held::Model(model.name.clone()),
            None => Held::Object(class.to_string()),
        })
    }

    fn class_held(&self, f: &Frame, written: &str, node: Node) -> Option<Held> {
        self.held_by_class(&self.resolve_in(f.source, written, &f.this, node)?)
    }

    fn values(&self, f: &Frame<'a>, node: Node<'a>) -> Option<Held> {
        let values = self.states(f, node);
        (!values.is_empty()).then_some(Held::Values(values))
    }

    /// Like `literals`, but also knows variables that hold fixed values.
    fn states(&self, f: &Frame<'a>, node: Node<'a>) -> Vec<String> {
        match (node.kind(), f.scope.get(f.source.s(node).trim_start_matches('$'))) {
            ("variable_name", Some(Held::Values(values))) => values.clone(),
            _ if is_property(node) => field(node, "object").map(|o| self.states(f, o)).unwrap_or_default(),
            _ => self.literals(f.source, node),
        }
    }

    /// `$request->user()`, `auth()->user()`, `Auth::guard('web')->user()`, `$this->user()` in a form request.
    fn asks_for_user(&self, f: &Frame<'a>, call: Node<'a>) -> bool {
        let (Some(root), links) = chain(f.source, call) else { return false };
        let steps: Vec<&str> = links[..links.len() - 1].iter().map(|l| l.name.as_str()).collect();
        match f.source.s(root).trim_start_matches('\\') {
            "$request" | "request()" | "Auth" | "auth()" | "Request" | "$req" => steps.iter().all(|s| *s == "guard"),
            "$this" => steps.is_empty() && self.method(&f.this, "user").is_none() || steps == ["request"],
            text => text.starts_with("auth(") || text.starts_with("request("),
        }
    }

    pub fn model_name(&self, held: &Held) -> Option<String> {
        match held {
            Held::Me => self.principal.clone(),
            Held::Model(name) => Some(name.clone()),
            _ => None,
        }
    }

    fn model_at(&self, f: &Frame<'a>, node: Node<'a>) -> Option<String> {
        self.model_name(&self.eval(f, node)?)
    }

    /// The model an expression holds, or a readable name for something unknown.
    /// Nothing for an object that is known not to be a record.
    fn subject(&self, f: &Frame<'a>, node: Node<'a>) -> Option<String> {
        match self.eval(f, node) {
            Some(held) => self.model_name(&held),
            None => Some(plain_name(f.source, node)),
        }
    }

    /// Whose status `$order->status` is.
    fn status_of(&self, f: &Frame<'a>, node: Node<'a>) -> Option<String> {
        let (object, _) = property(f.source, node).filter(|(_, p)| is_status_field(p))?;
        self.subject(f, object)
    }

    /// Whether an expression is the id of the signed-in user.
    fn is_my_id(&self, f: &Frame<'a>, node: Node<'a>) -> bool {
        let node = bare(node);
        let text = f.source.s(node).trim_start_matches('\\').replace(' ', "");
        if ["Auth::id()", "auth()->id()", "$request->user()?->id"].contains(&text.as_str()) {
            return true;
        }
        let object = match f.source.s(field(node, "name").unwrap_or(node)) {
            "id" if is_property(node) => field(node, "object"),
            "getKey" | "getAuthIdentifier" if is_member_call(node) => field(node, "object"),
            _ => None,
        };
        object.is_some_and(|o| self.eval(f, o) == Some(Held::Me))
    }

    /// Whether an expression is a value of the signed-in user's: `$user->team_id`,
    /// `$user->team->id`, or a variable that was set to one.
    fn is_mine(&self, f: &Frame<'a>, node: Node<'a>) -> bool {
        let node = bare(node);
        if node.kind() == "variable_name" {
            return f.hold.mine.contains(f.source.s(node).trim_start_matches('$'));
        }
        let of_me = |n: Node<'a>| self.eval(f, n) == Some(Held::Me);
        let Some((object, _)) = property(f.source, node) else { return self.is_my_id(f, node) };
        of_me(object) || property(f.source, bare(object)).is_some_and(|(user, _)| of_me(user))
    }

    /// Columns that a model limits to the user's own value in every query, and
    /// whether it does anything else to its queries.
    pub fn own_limits(&self, class: &str) -> (Vec<String>, bool) {
        let (parts, elsewhere) = self.parts(class);
        let mut unread = elsewhere.iter().any(|t| super::models::TENANT_TRAITS.contains(&t.as_str()));
        let mut bodies: Vec<(&'a Source, Node<'a>)> = vec![];
        let mut by_class = |source: &'a Source, written: &str| match self
            .resolve(source, written)
            .and_then(|c| self.method(&c, "apply"))
        {
            Some(method) => bodies.push((method.source, method.node)),
            None => unread = true,
        };
        let mut closures = vec![];
        for (source, node) in parts {
            // #[ScopedBy([TeamScope::class])]
            let above = source.s(node);
            let head = above.split("class ").next().unwrap_or("");
            if let Some(list) = head.split("ScopedBy(").nth(1) {
                for written in
                    list.split([',', '[', ']', '(', ')', ' ']).filter_map(|w| w.trim().strip_suffix("::class"))
                {
                    by_class(source, written);
                }
            }
            walk(node, &mut |n| {
                let is_scope = (is_member_call(n) || n.kind() == "scoped_call_expression")
                    && field(n, "name").is_some_and(|x| source.s(x) == "addGlobalScope");
                let Some(scope) = arguments(n).last().copied().filter(|_| is_scope) else { return };
                match scope.kind() {
                    "anonymous_function" | "arrow_function" => closures.push((source, scope)),
                    "object_creation_expression" => {
                        by_class(source, children(scope).first().map(|c| source.s(*c)).unwrap_or(""))
                    }
                    _ => by_class(source, class_text(source, scope).unwrap_or("")),
                }
            });
        }
        bodies.extend(closures);
        let mut columns = vec![];
        for (source, node) in bodies {
            let this = self.enclosing(source, node).unwrap_or_default();
            let frame = Frame {
                source,
                this,
                scope: Scope::new(),
                depth: MAX_CALL_DEPTH,
                function: node,
                returned: None,
                hold: Holding::default(),
            };
            let Some(body) = field(node, "body") else { continue };
            let mut wheres = 0;
            walk(body, &mut |n| {
                let Some(name) = field(n, "name").map(|x| source.s(x)).filter(|_| is_member_call(n)) else { return };
                if !name.starts_with("where") && !name.starts_with("orWhere") {
                    return;
                }
                wheres += 1;
                let link = Link { name: name.into(), args: arguments(n), node: n, is_property: false };
                let mut query = plain_query(source, n, "");
                self.read_filter(&frame, &link, &mut query);
                // Only signing in may decide whether the limit applies.
                let mut above = n.parent();
                let mut always = true;
                while let Some(p) = above.filter(|p| *p != body) {
                    if p.kind() == "if_statement" {
                        let asked = field(p, "condition").map(|c| source.s(c).to_lowercase()).unwrap_or_default();
                        always &= ["check()", "user()", "hasuser()", "$user"].iter().any(|t| asked.contains(t))
                            && !is_about_role(&asked);
                    }
                    above = p.parent();
                }
                if query.mine.is_empty() || !always || name.starts_with("or") {
                    unread = true;
                } else {
                    columns.extend(query.mine);
                }
            });
            // An empty scope limits nothing. One that calls something else might.
            unread |= wheres == 0 && children(body).iter().any(|c| c.kind() == "expression_statement");
        }
        (columns, unread)
    }

    /// The class and method a call lands on, if it is in this application.
    fn receiver(&self, f: &Frame<'a>, call: Node<'a>) -> Option<(String, String)> {
        let name = f.source.s(field(call, "name")?).to_string();
        let class = match field(call, "scope") {
            Some(scope) => self.resolve_in(f.source, f.source.s(scope), &f.this, call)?,
            None => match self.eval(f, field(call, "object")?)? {
                Held::Object(class) => class,
                held => self.class_of_model(&self.model_name(&held)?)?.to_string(),
            },
        };
        Some((class, name))
    }

    // -------------------------------------------------------------- queries

    fn read_queries(&self, f: &Frame<'a>, node: Node<'a>) -> Reading<'a> {
        let source = f.source;
        let mut out = Reading::default();
        let (Some(root), links) = chain(source, node) else { return out };
        let is_static = links.first().is_some_and(|l| l.node.kind() == "scoped_call_expression");
        let start = if is_static { self.class_held(f, source.s(root), root) } else { self.eval(f, root) };
        let mut me = start == Some(Held::Me);
        let mut model = start.as_ref().and_then(|h| self.model_name(h));
        // A record at hand, as opposed to a query.
        let mut loaded = model.is_some() && !is_static;
        let mut through_me = me;
        let mut query: Option<RawQuery> = None;
        let mut filled: Vec<Node<'a>> = vec![];
        let mut asked: Vec<Node<'a>> = vec![];
        let (mut unclear, mut locks) = (false, false);
        let (mut either, mut unscoped) = (false, false);

        for link in &links {
            let name = link.name.as_str();
            if name == "user" && model.is_none() && self.asks_for_user(f, link.node) {
                (me, through_me, loaded, model) = (true, true, true, self.principal.clone());
                continue;
            }
            let Some(current) = model.clone() else {
                // $order->notes()->create() with an unknown $order still tells which model is created.
                if link.args.is_empty() && !is_static {
                    model = self.model_like(name).map(|m| m.name.clone());
                }
                continue;
            };
            let pending = query.get_or_insert_with(|| plain_query(source, links[0].node, &current));
            if let Some(op) = operation(name).filter(|_| !link.is_property) {
                if !(loaded && op == Op::Read) {
                    let mut done = query.take().unwrap_or_else(|| plain_query(source, links[0].node, &current));
                    (done.op, done.method, done.on_loaded_record) = (op, name.to_string(), loaded);
                    let object = field(link.node, "object");
                    done.row = match op {
                        Op::Read => Some(link.node).filter(|_| FINDS_ONE.contains(&name)).and_then(|n| self.row(f, n)),
                        _ => object.and_then(|o| self.row(f, o)),
                    };
                    out.written.clone_from(&done.row);
                    done.unscoped = unscoped;
                    if either {
                        done.mine.clear(); // `where(...)->orWhere(...)`: a row can pass without the first
                    }
                    if name == "firstWhere" {
                        self.read_filter(f, link, &mut done);
                    }
                    out.queries.push(done);
                    let given = link.args.iter().chain(&filled).flat_map(|a| elements(source, *a));
                    out.writes.extend(
                        given
                            .filter(|(k, _)| k.as_deref().is_some_and(is_status_field))
                            .map(|(_, v)| (op, current.clone(), v)),
                    );
                    if op != Op::Read || FINDS_ONE.contains(&name) {
                        out.asks.extend(asked.drain(..).map(|v| (current.clone(), v, op != Op::Read)));
                        // A condition in a closure, a local scope or an `orWhere` may say anything about the status.
                        let hidden = op == Op::Update && !loaded && out.queries.last().is_some_and(|q| q.opaque);
                        out.asks_unclear.extend((unclear || either || hidden).then(|| current.clone()));
                    }
                    if locks {
                        out.locks.push(current.clone());
                    }
                }
                query = None;
                filled.clear();
                if op == Op::Create && !name.contains("nsert") && name != "createMany" || FINDS_ONE.contains(&name) {
                    (loaded, me) = (true, false);
                    continue;
                }
                return out;
            }
            if loaded && SAME_RECORD.contains(&name) {
                filled.extend(link.args.iter().copied());
                continue;
            }
            if name.starts_with("where") || name.starts_with("orWhere") {
                if let [column, between @ .., value] = link.args.as_slice()
                    && string(source, *column).is_some_and(|c| is_status_field(&c))
                {
                    // where('status', '!=', 'void') asks for every state but one.
                    let plain = between.iter().all(|o| string(source, *o).is_some_and(|o| o == "="));
                    let lists = plain && !name.contains("Not");
                    asked.extend(lists.then_some(*value));
                    unclear |= !lists || name.starts_with("orWhere");
                }
                self.read_filter(f, link, pending);
                either |= name.starts_with("orWhere");
                loaded = false;
                continue;
            }
            let relation = if link.args.is_empty() { self.relation(&current, name) } else { None };
            if let Some(to) = relation {
                let mut next = plain_query(source, links[0].node, &to.model);
                if through_me {
                    next.filters.push("*user".into()); // reached from the current user's own records
                    next.mine.push("*user".into());
                }
                if me && to.owned {
                    next.owner_filters.push("*user".into());
                }
                query = Some(next);
                (model, me) = (Some(to.model), false);
                loaded = link.is_property && !to.many;
                continue;
            }
            locks |= name == "lockForUpdate" || name == "lock";
            unscoped |= name.starts_with("withoutGlobalScope") || name.starts_with("newQueryWithoutScope");
            if ["when", "unless", "tap"].contains(&name) {
                pending.opaque = true;
            }
            either |= name.starts_with("orHas") || name.starts_with("orDoesnt") || name == "union";
            let builds = BUILDER_NAMES.contains(&name) || BUILDER_PREFIXES.iter().any(|p| name.starts_with(p));
            let scope_method = format!("scope{}{}", name[..1].to_uppercase(), &name[1..]);
            let is_scope = self.class_of_model(&current).is_some_and(|c| self.method(c, &scope_method).is_some());
            if is_scope {
                pending.opaque = true;
            } else if !builds {
                return out;
            }
            loaded = false;
        }
        if loaded {
            out.result = if me { Some(Held::Me) } else { model.map(Held::Model) };
        }
        out
    }

    fn read_filter(&self, f: &Frame<'a>, link: &Link<'a>, query: &mut RawQuery) {
        let source = f.source;
        let Some(first) = link.args.first() else {
            query.opaque = true;
            return;
        };
        if link.name.starts_with("whereKey") {
            query.filters.push("id".into());
        } else if let Some(column) = string(source, *first).or_else(|| {
            // $query->qualifyColumn('team_id')
            let inner = is_member_call(*first) && source.s(field(*first, "name")?) == "qualifyColumn";
            arguments(*first).first().filter(|_| inner).and_then(|a| string(source, *a))
        }) {
            let column = column.rsplit('.').next().unwrap_or("").to_string();
            let equals = match link.args.as_slice() {
                [_, _] => !link.name.contains("Not") && !link.name.contains("In"),
                [_, sign, _] => string(source, *sign).is_some_and(|s| s == "="),
                _ => false,
            };
            if equals && link.args.last().is_some_and(|v| self.is_mine(f, *v)) {
                query.mine.push(column.clone());
            }
            if link.args.last().is_some_and(|v| self.is_my_id(f, *v)) {
                query.owner_filters.push(column.clone());
            }
            query.filters.push(column);
        } else if first.kind() == "array_creation_expression" {
            for (column, value) in elements(source, *first) {
                let Some(column) = column else { continue };
                if self.is_my_id(f, value) {
                    query.owner_filters.push(column.clone());
                }
                if self.is_mine(f, value) {
                    query.mine.push(column.clone());
                }
                query.filters.push(column);
            }
        } else if link.name == "whereBelongsTo" {
            let held = self.eval(f, *first);
            let named = held.as_ref().and_then(|h| self.model_name(h)).unwrap_or_else(|| plain_name(source, *first));
            query.filters.push(relation_key(&named));
            if held == Some(Held::Me) {
                query.owner_filters.push(relation_key(&named));
            }
            if held == Some(Held::Me) || self.is_mine(f, *first) {
                query.mine.push(relation_key(&named));
            }
        } else {
            query.opaque = true;
        }
    }

    // -------------------------------------------------------------- function bodies

    pub fn read_body(&self, node: Node<'a>, f: Frame<'a>, visited: &mut Visited, route: &mut RawRoute) {
        let mut fixed: Vec<String> =
            f.scope.iter().filter(|(_, h)| matches!(h, Held::Values(_))).map(|h| format!("{h:?}")).collect();
        fixed.sort();
        let mut read = |visited: &mut Visited, route: &mut RawRoute| self.read_nodes(node, f.clone(), visited, route);
        visited.read(node.id(), &fixed.concat(), route, &mut read);
    }

    fn read_nodes(&self, node: Node<'a>, mut f: Frame<'a>, visited: &mut Visited, route: &mut RawRoute) {
        let Some(body) = field(node, "body") else { return };
        let mut nodes = Vec::new();
        walk(body, &mut |n| nodes.push(n));
        for n in nodes.iter().filter(|n| n.kind().ends_with("call_expression")) {
            match field(*n, "name").map(|x| f.source.s(x)) {
                Some("beginTransaction") => f.hold.begun.push((n.end_byte(), Some(n.id()))),
                Some("commit") => f.hold.begun.push((n.start_byte(), None)),
                _ => {}
            }
        }

        // Learn what each variable holds before reading how it is used.
        for n in &nodes {
            if let ("assignment_expression", Some(left), Some(right)) =
                (n.kind(), field(*n, "left"), field(*n, "right"))
                && left.kind() == "variable_name"
            {
                let name = f.source.s(left).trim_start_matches('$').to_string();
                let text = f.source.s(right);
                let signed_in = text.contains("user(") || text.contains("Auth::") || text.contains("auth(");
                if USERS.contains(&name.as_str()) && !signed_in && self.eval(&f, right).is_none() {
                    f.scope.remove(&name);
                    f.hold.strangers.insert(name.clone());
                }
                if self.is_mine(&f, right) {
                    f.hold.mine.insert(name.clone())
                } else {
                    f.hold.mine.remove(&name)
                };
                match is_request_key(f.source.s(right), &f.hold.keys) && right.kind() != "array_creation_expression" {
                    true => f.hold.keys.insert(name),
                    false => f.hold.keys.remove(&name),
                };
            }
            if let ("assignment_expression", Some(left), Some(right)) =
                (n.kind(), field(*n, "left"), field(*n, "right"))
                && left.kind() == "variable_name"
            {
                let name = f.source.s(left).trim_start_matches('$').to_string();
                if let Some(held) = self.eval(&f, right) {
                    f.scope.insert(name.clone(), held);
                }
                let given =
                    Given { from: n.end_byte(), row: self.row_or_new(&f, right), locked: self.locked(&f, right) };
                f.hold.given.entry(name).or_default().push(given);
            }
            if n.kind() == "foreach_statement" {
                for each in children(*n).into_iter().skip(1).filter(|c| c.kind() == "variable_name") {
                    let given = Given { from: each.end_byte(), row: self.row_or_new(&f, *n), locked: None };
                    f.hold.given.entry(f.source.s(each).trim_start_matches('$').into()).or_default().push(given);
                }
            }
        }

        for n in nodes {
            match n.kind() {
                "assignment_expression" => {
                    let (Some(left), Some(right)) = (field(n, "left"), field(n, "right")) else { continue };
                    if property(f.source, left).is_some_and(|(_, p)| p.contains("idempoten")) {
                        route.key_values.push(is_request_key(f.source.s(right), &f.hold.keys));
                    }
                    if let Some(subject) = self.status_of(&f, left) {
                        let row = property(f.source, left).and_then(|(o, _)| self.row(&f, o));
                        self.write_status(&f, subject, right, false, (row, n.id()), route);
                    }
                }
                "binary_expression" => self.read_comparison(&f, n, route),
                "array_element_initializer" if is_stored(f.source, n) => {
                    if let [column, value] = children(n).as_slice()
                        && string(f.source, *column).is_some_and(|c| c.contains("idempoten"))
                    {
                        route.key_values.push(is_request_key(f.source.s(*value), &f.hold.keys));
                    }
                }
                "object_creation_expression" => {
                    let written = children(n).first().map(|c| f.source.s(*c)).unwrap_or("");
                    if let Some(Held::Model(model)) =
                        self.class_held(&f, written, n).filter(|_| is_kept(f.source, n, body))
                    {
                        route.queries.push(RawQuery {
                            op: Op::Create,
                            method: "new".into(),
                            ..plain_query(f.source, n, &model)
                        });
                    }
                }
                "function_call_expression" => self.read_function_call(&f, n, visited, route),
                _ if is_member_call(n) || n.kind() == "scoped_call_expression" => {
                    self.follow(&f, n, visited, route);
                    self.read_link(&f, n, route);
                    self.note_unread(&f, n, route);
                    // Read each chain as one query, from its outermost call.
                    if !is_continued(n) {
                        self.record_queries(&f, n, route);
                    }
                }
                _ => {}
            }
        }
    }

    // -------------------------------------------------------------- which record it is

    /// A name for the record an expression holds. The same name means the same
    /// row. Nothing when the scan cannot tell which row it is.
    fn row(&self, f: &Frame<'a>, node: Node<'a>) -> Option<String> {
        let source = f.source;
        let node = bare(node);
        match node.kind() {
            "variable_name" => {
                let name = source.s(node).trim_start_matches('$');
                // A parameter of a closure is not the variable of that name around it.
                let mut around = function_around(node);
                while let Some(function) = around.filter(|n| *n != f.function) {
                    if parameters(source, function).iter().any(|p| p.name == name) {
                        return Some(row_of_variable(source, function, name));
                    }
                    around = function_around(function);
                }
                let given = f.hold.given.get(name).and_then(|g| g.iter().rfind(|g| g.from <= node.start_byte()));
                Some(given.map_or_else(|| row_of_variable(source, f.function, name), |g| g.row.clone()))
            }
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let (object, name) = property(source, node)?;
                Some(format!("{}->{name}", self.row(f, object)?))
            }
            "integer" | "string" => Some(source.s(node).to_string()),
            _ if is_member_call(node) || node.kind() == "scoped_call_expression" => {
                let (root, links) = chain(source, node);
                let root = root?;
                if ["$request", "request()"].contains(&source.s(root)) {
                    return Some(source.s(node).to_string()); // what the request holds does not change
                }
                let is_static = links.first().is_some_and(|l| l.node.kind() == "scoped_call_expression");
                let mut row = if is_static { None } else { self.row(f, root) };
                // Whether the chain is at a record, or still builds a query for one.
                let mut at_record = !is_static;
                for link in &links {
                    let name = link.name.as_str();
                    row = match name {
                        _ if link.is_property => row.filter(|_| at_record).map(|r| format!("{r}->{name}")),
                        "getKey" if at_record => row.map(|r| format!("{r}->id")),
                        _ if at_record && SAME_RECORD.contains(&name) => row,
                        "find" | "findOrFail" | "findOr" | "whereKey" => {
                            link.args.first().and_then(|a| self.row(f, *a)).map(|r| of_id(&r))
                        }
                        "where" | "firstWhere" if is_id_filter(source, link) => {
                            link.args.last().and_then(|a| self.row(f, *a)).map(|r| of_id(&r))
                        }
                        // Further conditions on one row leave that row or none.
                        _ if !at_record && (name.starts_with("where") || BUILDER_NAMES.contains(&name)) => row,
                        _ if !at_record && ["with", "select", "lock"].iter().any(|p| name.starts_with(p)) => row,
                        "first" | "firstOrFail" | "sole" | "firstOr" if !at_record => row,
                        _ => None,
                    };
                    let finds = FINDS_ONE.contains(&name);
                    if finds && row.is_none() {
                        row = Some(format!("found@{}:{}", source.rel, link.node.end_byte()));
                    }
                    at_record = finds || at_record && (link.is_property || SAME_RECORD.contains(&name));
                }
                row
            }
            _ => None,
        }
    }

    fn row_or_new(&self, f: &Frame<'a>, node: Node<'a>) -> String {
        self.row(f, node).unwrap_or_else(|| format!("new@{}:{}", f.source.rel, node.start_byte()))
    }

    /// The transaction in which an expression reads one record under a lock.
    fn locked(&self, f: &Frame<'a>, node: Node<'a>) -> Option<usize> {
        let node = bare(node);
        if node.kind() == "variable_name" {
            return self.given(f, node)?.locked;
        }
        let (root, links) = chain(f.source, node);
        let last = links.last()?;
        if links.iter().all(|l| SAME_RECORD.contains(&l.name.as_str())) {
            return self.given(f, root?)?.locked;
        }
        let locks = links.iter().any(|l| l.name == "lockForUpdate");
        let ends = FINDS_ONE.contains(&last.name.as_str()) || SAME_RECORD.contains(&last.name.as_str());
        let plain = links.iter().filter(|l| FINDS_ONE.contains(&l.name.as_str())).count() == 1;
        (locks && ends && plain).then(|| self.transaction(f, node)).flatten()
    }

    fn given<'f>(&self, f: &'f Frame<'a>, variable: Node<'a>) -> Option<&'f Given> {
        let name = f.source.s(variable).trim_start_matches('$');
        let given = f.hold.given.get(name)?.iter().rfind(|g| g.from <= variable.start_byte())?;
        (self.row(f, variable).as_ref() == Some(&given.row)).then_some(given)
    }

    fn record_queries(&self, f: &Frame<'a>, node: Node<'a>, route: &mut RawRoute) {
        let reading = self.read_queries(f, node);
        let transaction = self.transaction(f, node);
        route.locks.extend(reading.locks.iter().map(|m| (m.clone(), transaction)));
        let asks = reading.asks.iter().any(|(_, _, in_write)| *in_write);
        for (op, model, value) in reading.writes {
            if op == Op::Create {
                for state in self.states(f, value) {
                    route.status_starts.push(RawStatus { subject: model.clone(), state });
                }
            } else {
                self.write_status(f, model, value, asks, (reading.written.clone(), node.id()), route);
            }
        }
        let mut covers: Vec<Part> = f.hold.within.clone();
        covers.extend(self.branch(f, node));
        let row = self.row(f, node);
        let check = |subject: String, states: Vec<String>, hold: Hold| StateCheck {
            subject,
            hold: if states.is_empty() { Hold::Unclear } else { hold },
            states,
            refuses: false,
            covers: covers.clone(),
            refused: None,
            row: row.clone(),
            query: node.id(),
            trail: self.trail(f, node),
            beside: None,
            at: f.source.at(node),
        };
        for (model, value, in_write) in reading.asks {
            let states = self.states(f, value);
            for state in &states {
                route.status_accepts.push(RawStatus { subject: model.clone(), state: state.clone() });
            }
            let hold = match transaction.filter(|_| reading.locks.contains(&model)) {
                _ if reading.asks_unclear.contains(&model) => Hold::Unclear,
                _ if in_write => Hold::InWrite,
                Some(transaction) => Hold::Locked(transaction),
                None => Hold::Free,
            };
            route.state_checks.push(check(model, states, hold));
        }
        for model in reading.asks_unclear {
            route.state_checks.push(check(model, vec![], Hold::Unclear));
        }
        route.queries.extend(reading.queries);
    }

    fn read_function_call(&self, f: &Frame<'a>, node: Node<'a>, visited: &mut Visited, route: &mut RawRoute) {
        let Some(function) = field(node, "function") else { return };
        // $action($order), ($this->action)($order)
        if let Some(Held::Object(class)) = self.eval(f, function) {
            self.enter(f, &class, "__invoke", node, visited, route);
            return;
        }
        if f.source.s(function) != "in_array" {
            return;
        }
        if let [on, list, ..] = arguments(node).as_slice()
            && let Some(subject) = self.status_of(f, *on)
        {
            self.accept(f, (node, *on), true, subject, self.states(f, *list), route);
        }
    }

    /// Things one call asks of the request, the framework or a status.
    fn read_link(&self, f: &Frame<'a>, node: Node<'a>, route: &mut RawRoute) {
        let source = f.source;
        let Some(name) = field(node, "name").map(|n| source.s(n)) else { return };
        let args = arguments(node);
        let text = args.first().and_then(|a| string(source, *a));
        let on = field(node, "object").or(field(node, "scope"));
        let on_request = on.is_some_and(|o| ["$request", "request()", "$this->request"].contains(&source.s(o)));
        let on_database = on.is_some_and(|o| ["DB", "\\DB", "Db"].contains(&source.s(o)));
        match name {
            "sharedLock" | "block" | "withoutOverlapping" | "serializable" => route.may_lock = true,
            "lock" if on.is_some_and(|o| source.s(o).contains("Cache") || source.s(o).contains("Redis")) => {
                route.may_lock = true
            }
            // Writes that no model shows.
            "table" | "statement" | "unprepared" | "affectingStatement" | "update" | "delete" if on_database => {
                route.may_lock = true
            }
            _ if on_database && args.first().is_some_and(|a| source.s(*a).to_lowercase().contains("for update")) => {
                route.may_lock = true
            }
            "validate" | "validateWithBag" => {
                for arg in args.iter().filter(|a| a.kind() == "array_creation_expression") {
                    self.read_rules(source, *arg, route);
                }
            }
            "header" if on_request && args.len() <= 2 => {
                if let Some(name) = text {
                    route.add_header(&name);
                }
            }
            "input" | "string" | "integer" | "boolean" | "float" | "date" if on_request => {
                if let Some(name) = text.filter(|n| !n.contains('.')) {
                    let kind = match source.s(field(node, "name").unwrap_or(node)) {
                        "integer" => Some(FieldType::Int),
                        "boolean" => Some(FieldType::Bool),
                        "float" => Some(FieldType::Decimal),
                        "date" => Some(FieldType::Date),
                        _ => None,
                    };
                    route.add_body(RawBody { name, kind, ..Default::default() });
                }
            }
            "authorize" | "can" | "cannot" | "allows" | "denies" | "allowIf" => {
                if let Some(ability) = text {
                    let subject = args.get(1).and_then(|a| self.model_at(f, *a));
                    let rule = subject.map(|m| format!("{m}Policy::{ability}")).unwrap_or(ability);
                    route.add_call(&rule);
                    // `authorize` throws. The others only answer.
                    let when = match source.s(field(node, "name").unwrap_or(node)) {
                        "authorize" => None,
                        "cannot" | "denies" => Some(true),
                        _ => Some(false),
                    };
                    let turned_away =
                        |when| self.turned(f, node).is_some_and(|t| t.when == when && t.by_role && t.parts.is_empty());
                    let thrown = || caught_in(node).is_empty() && f.hold.caught.is_empty();
                    let sure = when.map_or_else(thrown, turned_away);
                    let on = args.get(1).and_then(|a| self.model_at(f, *a));
                    if sure && self.always(f, node) && self.is_first(f, node, on.as_ref(), route) {
                        let (class, ability) = rule.split_once("::").unwrap_or(("", &rule));
                        let read = self.by_short_name(class).is_some_and(|c| self.method(c, ability).is_some());
                        if !read {
                            route.unread_guard.get_or_insert(format!("`{rule}` ({})", source.at(node)));
                        }
                        route.gates.push((rule, args.get(1).and_then(|a| self.row(f, *a))));
                    }
                }
            }
            // $hold->user->is($request->user())
            "is" | "isNot" => {
                let (Some(on), Some(other)) = (on, args.first()) else { return };
                for (a, b) in [(on, *other), (*other, on)] {
                    // $order->team->is($request->user()->team)
                    let mine = property(source, b).is_some_and(|(o, _)| self.eval(f, o) == Some(Held::Me));
                    if let Some((record, relation)) = property(source, a).filter(|_| mine)
                        && let Some(subject) = self.model_at(f, record)
                    {
                        self.guard(f, node, name == "is", record, (subject, relation_key(&relation)), false, route);
                    }
                    if self.eval(f, b) == Some(Held::Me) {
                        let relation = if is_member_call(a) {
                            field(a, "object").zip(field(a, "name").map(|n| source.s(n).to_string()))
                        } else {
                            property(source, a)
                        };
                        let on = relation.and_then(|(o, r)| Some((o, self.model_at(f, o)?, r)));
                        if let Some((record, subject, relation)) = on {
                            self.guard(f, node, name == "is", record, (subject, relation_key(&relation)), true, route);
                        }
                    }
                }
            }
            // $payment->status->isOpen()
            _ => {
                let Some(subject) = on.and_then(|o| self.status_of(f, o)) else { return };
                if let Some(cases) = self.status_enums.get(&subject).map(|e| self.cases_where(e, name))
                    && let Some(on) = on
                {
                    self.accept(f, (node, on), true, subject, cases, route);
                }
            }
        }
    }

    /// Notes a call that can turn the request away because of a record, and that
    /// leads out of the application's code: `abort_unless($user->owns($order), 403)`.
    fn note_unread(&self, f: &Frame<'a>, node: Node<'a>, route: &mut RawRoute) {
        let known = ["is", "isNot", "can", "cannot", "allows", "denies", "authorize", "exists", "contains"];
        let name = field(node, "name").map(|n| f.source.s(n)).unwrap_or("");
        if known.contains(&name) || self.turned(f, node).is_none() {
            return;
        }
        let is_read = self.receiver(f, node).is_some_and(|(class, name)| self.method(&class, &name).is_some());
        let about = |a: Node<'a>| {
            let of = |n: Node<'a>| self.model_at(f, n).filter(|m| Some(m) != self.principal.as_ref());
            of(a).is_some() || property(f.source, a).is_some_and(|(o, _)| of(o).is_some())
        };
        if !is_read && arguments(node).into_iter().any(about) {
            route.unread_guard.get_or_insert(format!("`{name}` ({})", f.source.at(node)));
        }
    }

    /// Reads the called method as if it were written inline.
    fn follow(&self, f: &Frame<'a>, call: Node<'a>, visited: &mut Visited, route: &mut RawRoute) {
        if let Some((class, name)) = self.receiver(f, call) {
            self.enter(f, &class, &name, call, visited, route);
        }
    }

    fn enter(
        &self,
        f: &Frame<'a>,
        class: &str,
        name: &str,
        call: Node<'a>,
        visited: &mut Visited,
        route: &mut RawRoute,
    ) {
        let Some(method) = self.method(class, name) else { return };
        if f.depth >= MAX_CALL_DEPTH {
            route.status_unclear = true; // whatever it writes goes unread
            return;
        }
        route.add_call(&format!("{}::{name}", last_part(class)));
        let given = named_arguments(f.source, call);
        let part = |n: Node| (f.source.rel.clone(), n.byte_range());
        let mut hold = Holding {
            transaction: self.transaction(f, call),
            trail: self.trail(f, call),
            sometimes: !self.always(f, call),
            within: f.hold.within.iter().cloned().chain(self.branch(f, call)).collect(),
            caught: f.hold.caught.iter().cloned().chain(caught_in(call).into_iter().map(part)).collect(),
            last: self.is_last(f, call),
            answered: self.has_answered(f, call),
            ..Holding::default()
        };
        if let Some(object) = field(call, "object") {
            let given = Given { from: 0, row: self.row_or_new(f, object), locked: self.locked(f, object) };
            hold.given.insert("this".into(), vec![given]);
        }
        let mut scope = Scope::new();
        for (i, p) in parameters(method.source, method.node).into_iter().enumerate() {
            let arg = given
                .iter()
                .find(|(n, _)| n.as_ref() == Some(&p.name))
                .or_else(|| given.get(i).filter(|(n, _)| n.is_none()));
            let held = match arg {
                Some((_, value)) => self.eval(f, *value).or_else(|| self.typed(method.source, &p.kind)),
                None => p.default.map(|d| self.literals(method.source, d)).filter(|v| !v.is_empty()).map(Held::Values),
            };
            if let Some((_, value)) = arg {
                let given = Given { from: 0, row: self.row_or_new(f, *value), locked: self.locked(f, *value) };
                hold.given.insert(p.name.clone(), vec![given]);
            }
            if let Some((_, value)) = arg {
                if self.is_mine(f, *value) {
                    hold.mine.insert(p.name.clone());
                }
                if is_request_key(f.source.s(*value), &f.hold.keys) {
                    hold.keys.insert(p.name.clone());
                }
            }
            if let Some(held) = held {
                scope.insert(p.name, held);
            }
        }
        let inner = Frame {
            source: method.source,
            this: class.to_string(),
            scope,
            depth: f.depth + 1,
            function: method.node,
            returned: self.turned(f, call),
            hold,
        };
        self.read_body(method.node, inner, visited, route);
    }

    // -------------------------------------------------------------- comparisons

    fn read_comparison(&self, f: &Frame<'a>, node: Node<'a>, route: &mut RawRoute) {
        let op = operator(f.source, node);
        if !["===", "!==", "==", "!="].contains(&op) {
            return;
        }
        let equal = op.starts_with('=');
        let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else { return };
        for (a, b) in [(left, right), (right, left)] {
            let record = || property(f.source, bare(a)).map(|(o, _)| o).unwrap_or(a);
            if let Some((subject, key)) = self.owner_key(f, a, b) {
                // $project->owner->id
                let through = key != snake(&property(f.source, bare(a)).map(|(_, k)| k).unwrap_or_default());
                let record = if through { property(f.source, record()).map_or(a, |(o, _)| o) } else { record() };
                self.guard(f, node, equal, record, (subject, key), true, route);
            } else if let Some((subject, key)) = self.shared_key(f, a, b) {
                self.guard(f, node, equal, record(), (subject, key), false, route);
            } else if let Some(subject) = self.status_of(f, a) {
                self.accept(f, (node, a), equal, subject, self.states(f, b), route);
            }
        }
    }

    /// `$project->team_id` and the user's own team, to (`Project`, `team_id`).
    pub fn shared_key(&self, f: &Frame<'a>, a: Node<'a>, b: Node<'a>) -> Option<(String, String)> {
        let (object, key) = property(f.source, bare(a)).filter(|_| self.is_mine(f, b))?;
        (self.eval(f, object) != Some(Held::Me)).then_some((self.subject(f, object)?, snake(&key)))
    }

    /// Whether this runs for every request of the route, or is only skipped for a role.
    fn always(&self, f: &Frame<'a>, node: Node<'a>) -> bool {
        !f.hold.sometimes && self.branch_except(f, node, &is_about_role).is_none()
    }

    /// The part of the function around a node that may be skipped.
    fn branch_except(&self, f: &Frame<'a>, node: Node<'a>, harmless: &dyn Fn(&str) -> bool) -> Option<Node<'a>> {
        let own = f.function.byte_range();
        enclosing_branch(f.source, node, harmless).filter(|b| own.contains(&b.start_byte()) && b.byte_range() != own)
    }

    /// Whether the function, and each one that called it, has nothing left to do after this call.
    fn is_last(&self, f: &Frame<'a>, call: Node<'a>) -> bool {
        let mut up = call.parent();
        while let Some(n) = up.filter(|n| n.kind() == "parenthesized_expression") {
            up = n.parent();
        }
        (f.depth == 0 || f.hold.last)
            && up.is_some_and(|n| n.kind() == "return_statement" && function_around(n) == Some(f.function))
    }

    /// Whether an earlier `return` may have answered with a record.
    fn has_answered(&self, f: &Frame<'a>, node: Node<'a>) -> bool {
        let mut answered = f.hold.answered;
        walk(f.function, &mut |n| {
            if n.kind() != "return_statement" || n.end_byte() > node.start_byte() || answered {
                return;
            }
            if function_around(n) != Some(f.function) || enclosing_branch(f.source, n, &is_about_role).is_none() {
                return;
            }
            walk(n, &mut |v| {
                let text = f.source.s(v);
                answered |= v.kind() == "variable_name"
                    && !["$this", "$request"].contains(&text)
                    && !matches!(self.eval(f, v), Some(Held::Me | Held::Object(_) | Held::Values(_)));
            });
        });
        answered
    }

    /// Whether nothing was shown or changed before this check of a model's record.
    fn is_first(&self, f: &Frame<'a>, node: Node<'a>, model: Option<&String>, route: &RawRoute) -> bool {
        let changes = |q: &RawQuery| matches!(q.op, Op::Update | Op::Delete) && model.is_none_or(|m| q.model == *m);
        !self.has_answered(f, node) && !route.queries.iter().any(changes)
    }

    /// Whether and how the request is turned away for an expression.
    fn turned(&self, f: &Frame<'a>, node: Node<'a>) -> Option<Turned> {
        let source = f.source;
        let part = |n: Node| (source.rel.clone(), n.byte_range());
        let found = refusal(source, node)?;
        let caller = |function: Node| f.returned.as_ref().filter(|_| function == f.function);
        let (mut when, mut of_caller) = (found.when, None);
        let (parts, refused) = match found.leave {
            Leave::Throws(block) => {
                (caught_in(node).into_iter().map(part).chain(f.hold.caught.iter().cloned()).collect(), block.map(part))
            }
            Leave::Answers(function) => {
                let turned = caller(function)?;
                when = turned.when != found.when;
                of_caller = Some(turned);
                (turned.parts.clone(), turned.refused.clone())
            }
            Leave::Returns { function, value, block } => {
                // `return false` to a caller that turns the request away for it.
                let heard = caller(function).filter(|t| value == Some(t.when));
                let leaves = function == f.function && (f.depth == 0 || f.hold.last);
                of_caller = heard;
                match heard {
                    Some(turned) => (turned.parts.clone(), Some(part(block))),
                    None if leaves => (vec![], Some(part(block))),
                    None => (vec![part(function)], Some(part(block))),
                }
            }
        };
        let settled = |harmless: &dyn Fn(&str) -> bool| settles(source, node, when, harmless);
        Some(Turned {
            when,
            parts,
            refused,
            by_role: settled(&is_about_role) && of_caller.is_none_or(|t| t.by_role),
            by_status: settled(&is_about_status) && of_caller.is_none_or(|t| t.by_status),
        })
    }

    /// `$project->owner_id` and the user's id, to (`Project`, `owner_id`).
    pub fn owner_key(&self, f: &Frame<'a>, a: Node<'a>, b: Node<'a>) -> Option<(String, String)> {
        let (object, key) = property(f.source, bare(a)).filter(|_| self.is_my_id(f, b))?;
        if key != "id" {
            return Some((self.subject(f, object)?, snake(&key)));
        }
        // $project->owner->id
        let (record, relation) = property(f.source, object)?;
        Some((self.model_at(f, record)?, relation_key(&relation)))
    }

    /// Notes a comparison with the user, if it guards: others have to be turned away.
    #[allow(clippy::too_many_arguments)]
    fn guard(
        &self,
        f: &Frame<'a>,
        node: Node<'a>,
        equal: bool,
        record: Node<'a>,
        (subject, key): (String, String),
        by_owner: bool,
        route: &mut RawRoute,
    ) {
        if let Some(turned) = self.turned(f, node).filter(|t| t.when != equal) {
            // It counts for a proof if it ends the request before anything is done with the record.
            let acts_first = turned.refused.as_ref().is_some_and(|(file, block)| {
                let text =
                    (*file == f.source.rel).then(|| f.function.descendant_for_byte_range(block.start, block.end));
                text.flatten().is_none_or(|b| acts(f.source, b))
            });
            let firm = turned.by_role
                && turned.parts.is_empty()
                && !acts_first
                && self.always(f, node)
                && self.is_first(f, node, Some(&subject), route);
            let (at, row) = (f.source.at(node), self.row(f, record));
            if !by_owner {
                let sign = OwnerSign { subject, key, name: String::new(), at, firm, effect: Effect::Throws, row };
                route.tenant_guards.push(sign);
                return;
            }
            let name = format!(
                "{}::{}",
                last_part(&self.enclosing(f.source, node).unwrap_or_default()),
                enclosing_method(f.source, node)
            );
            route.add_call(&name);
            route.owner_guards.push(OwnerSign { subject, key, name, at, firm, effect: Effect::Throws, row });
        }
    }

    /// Notes which states the route goes on with. `on` is the status that is
    /// compared, such as `$order->status`.
    fn accept(
        &self,
        f: &Frame<'a>,
        (node, on): (Node<'a>, Node<'a>),
        equal: bool,
        subject: String,
        states: Vec<String>,
        route: &mut RawRoute,
    ) {
        let mut check = StateCheck {
            subject: subject.clone(),
            states: states.clone(),
            refuses: false,
            hold: self.holds(f, node, on),
            covers: f.hold.within.clone(),
            refused: None,
            row: property(f.source, on).and_then(|(o, _)| self.row(f, o)),
            query: node.id(),
            trail: self.trail(f, node),
            beside: self.beside(f, node, on),
            at: f.source.at(node),
        };
        check.covers.extend(self.branch(f, node));
        // An arm of `match (true)` names an outcome, which may as well be a refusal.
        if is_match_arm(node) {
            check.hold = Hold::Unclear;
            route.state_checks.push(check);
            return;
        }
        let turned_away = self.turned(f, node);
        let goes_on = turned_away.as_ref().map_or(equal, |t| equal != t.when);
        check.refuses = !goes_on;
        match turned_away {
            Some(turned) if turned.by_status => {
                check.covers.extend(turned.parts);
                check.refused = turned.refused;
            }
            None if equal && settles(f.source, node, false, &is_about_status) => match body_it_guards(f.source, node) {
                Some(body) => check.covers.push((f.source.rel.clone(), body.byte_range())),
                None => check.hold = Hold::Unclear,
            },
            _ => check.hold = Hold::Unclear,
        }
        if states.is_empty() {
            check.hold = Hold::Unclear;
        }
        route.state_checks.push(check);
        if goes_on {
            route.status_accepts.extend(states.into_iter().map(|state| RawStatus { subject: subject.clone(), state }));
        }
    }

    fn branch(&self, f: &Frame<'a>, node: Node<'a>) -> Option<Part> {
        self.branch_except(f, node, &|_| false).map(|b| (f.source.rel.clone(), b.byte_range()))
    }

    /// Another column of the same record in the condition around a check of its status.
    fn beside(&self, f: &Frame<'a>, node: Node<'a>, status: Node<'a>) -> Option<String> {
        let (record, _) = property(f.source, status)?;
        let record = f.source.s(record);
        let mut whole = node;
        while let Some(parent) = whole
            .parent()
            .filter(|p| matches!(p.kind(), "parenthesized_expression" | "unary_op_expression" | "binary_expression"))
        {
            whole = parent;
        }
        let mut found = None;
        walk(whole, &mut |n| {
            if let Some((object, name)) = property(f.source, n).filter(|(o, _)| f.source.s(*o) == record)
                && !is_status_field(&name)
                && !is_member_call(n)
            {
                let _ = object;
                found.get_or_insert(name);
            }
        });
        found
    }

    /// The transaction a node runs in, if the scan can see one.
    fn transaction(&self, f: &Frame<'a>, node: Node<'a>) -> Option<usize> {
        let mut current = node;
        while let Some(parent) = current.parent() {
            let is_call = is_member_call(parent) || parent.kind() == "scoped_call_expression";
            if is_call
                && field(parent, "arguments") == Some(current)
                && field(parent, "name").is_some_and(|n| f.source.s(n) == "transaction")
            {
                return Some(parent.id());
            }
            current = parent;
        }
        let by_hand = f.hold.begun.iter().rfind(|(at, _)| *at <= node.start_byte()).map(|(_, id)| *id);
        by_hand.unwrap_or(f.hold.transaction)
    }

    fn trail(&self, f: &Frame<'a>, node: Node<'a>) -> Vec<Spot> {
        let mut trail = f.hold.trail.clone();
        trail.push((f.source.rel.clone(), node.start_byte()));
        trail
    }

    /// Whether the record whose status is compared is the one that was locked.
    fn holds(&self, f: &Frame<'a>, node: Node<'a>, status: Node<'a>) -> Hold {
        let Some((record, _)) = property(f.source, status) else { return Hold::Free };
        let locked = Some(bare(record)).filter(|r| r.kind() == "variable_name").and_then(|r| self.given(f, r)?.locked);
        match locked {
            Some(transaction) if self.transaction(f, node) == Some(transaction) => Hold::Locked(transaction),
            Some(_) => Hold::Unclear,
            None => Hold::Free,
        }
    }

    fn write_status(
        &self,
        f: &Frame<'a>,
        subject: String,
        value: Node<'a>,
        asks: bool,
        (row, query): (Option<String>, usize),
        route: &mut RawRoute,
    ) {
        route.state_writes.push(StateWrite {
            subject: subject.clone(),
            asks,
            transaction: self.transaction(f, value),
            row,
            query,
            trail: self.trail(f, value),
        });
        let states = self.states(f, value);
        if states.is_empty() {
            let text = f.source.s(value);
            let from_request =
                ["$request", "$validated", "validated(", "input(", "$data"].iter().any(|t| text.contains(t));
            route.status_from_request |= from_request;
            route.status_unclear |= !from_request;
        }
        route.status_writes.extend(states.into_iter().map(|state| RawStatus { subject: subject.clone(), state }));
    }

    // -------------------------------------------------------------- validation rules

    /// The rules of a form request: the array its `rules` method returns.
    pub fn read_form_rules(&self, source: &Source, method: Node, route: &mut RawRoute) {
        let mut array = None;
        walk(method, &mut |n| {
            if array.is_none() && n.kind() == "return_statement" {
                array = first(n, &["array_creation_expression"]);
            }
        });
        if let Some(array) = array {
            self.read_rules(source, array, route);
        }
    }

    fn read_rules(&self, source: &Source, array: Node, route: &mut RawRoute) {
        for (name, value) in elements(source, array) {
            let Some(name) = name.filter(|n| !n.contains('.')) else { continue };
            let mut field = RawBody { name, required: Some(false), ..Default::default() };
            let rules: Vec<Node> = match value.kind() {
                "array_creation_expression" => elements(source, value).into_iter().map(|(_, v)| v).collect(),
                _ => vec![value],
            };
            for rule in rules {
                match string(source, rule) {
                    Some(text) => text.split('|').for_each(|r| self.read_rule(r, &mut field)),
                    None => self.read_rule_object(source, rule, &mut field),
                }
            }
            route.add_body(field);
        }
    }

    fn read_rule(&self, rule: &str, field: &mut RawBody) {
        let (key, value) = rule.split_once(':').unwrap_or((rule, ""));
        match key {
            "required" => field.required = Some(true),
            "integer" => field.kind = Some(FieldType::Int),
            "numeric" | "decimal" => field.kind = Some(FieldType::Decimal),
            "boolean" | "accepted" => field.kind = Some(FieldType::Bool),
            "date" | "after" | "before" | "date_format" => field.kind = Some(FieldType::Date),
            "uuid" => field.kind = Some(FieldType::Uuid),
            "string" | "email" => field.kind = Some(FieldType::Text),
            "array" => field.kind = Some(FieldType::Json),
            "digits" => {
                field.values = value.parse().map(|n| vec!["1".repeat(std::cmp::min(n, 40))]).unwrap_or_default()
            }
            "digits_between" => {
                field.values = value
                    .split(',')
                    .next()
                    .and_then(|n| n.parse().ok())
                    .map(|n: usize| vec!["1".repeat(n.min(40))])
                    .unwrap_or_default()
            }
            "min" | "gt" | "gte" => field.min = value.parse().ok(),
            "max" | "lt" | "lte" => field.max = value.parse().ok(),
            "in" => field.values = value.split(',').map(|v| v.trim_matches('"').to_string()).collect(),
            "exists" => {
                let table = value.split(',').next().unwrap_or("");
                field.references = self.model_of_table(table);
            }
            _ => {}
        }
    }

    /// `Rule::exists('items')`, `Rule::enum(Paper::class)->only([...])`, `Rule::in([...])`, `new Enum(Paper::class)`.
    fn read_rule_object(&self, source: &Source, rule: Node, field: &mut RawBody) {
        let (root, links) = chain(source, rule);
        let created = root.filter(|r| r.kind() == "object_creation_expression" && links.is_empty());
        let (name, args) = match (created, links.first()) {
            (Some(new), _) => (
                children(new).first().map(|c| last_part(source.s(*c)).to_lowercase()).unwrap_or_default(),
                arguments(new),
            ),
            (None, Some(link)) if root.map(|r| last_part(source.s(r))) == Some("Rule") => {
                (link.name.to_lowercase(), link.args.clone())
            }
            _ => return,
        };
        let Some(arg) = args.first() else { return };
        match name.as_str() {
            "exists" => {
                let by_class = class_text(source, *arg)
                    .and_then(|c| self.resolve(source, c))
                    .and_then(|c| Some(self.model_of_class(&c)?.name.clone()));
                field.references = by_class.or_else(|| self.model_of_table(&string(source, *arg)?));
            }
            "in" => field.values = self.literals(source, *arg),
            "enum" => {
                let all = class_text(source, *arg)
                    .and_then(|c| self.classes.get(&self.resolve(source, c)?))
                    .map(|c| c.constants.iter().map(|(_, v)| v.clone()).collect());
                let only = links
                    .iter()
                    .find(|l| l.name == "only")
                    .map(|l| l.args.iter().flat_map(|a| self.literals(source, *a)).collect());
                field.values = only.or(all).unwrap_or_default();
            }
            _ => {}
        }
    }

    fn model_of_table(&self, table: &str) -> Option<String> {
        let table = table.rsplit('.').next().unwrap_or(table);
        self.models.iter().find(|m| m.table == table).map(|m| m.name.clone())
    }
}

fn operation(name: &str) -> Option<Op> {
    Some(match name {
        "create" | "insert" | "insertGetId" | "insertOrIgnore" | "firstOrCreate" | "createMany" | "createOrFirst"
        | "forceCreate" | "createQuietly" => Op::Create,
        "update" | "save" | "saveQuietly" | "updateQuietly" | "increment" | "decrement" | "updateOrCreate"
        | "upsert" | "touch" | "updateOrFail" | "saveOrFail" | "push" => Op::Update,
        "delete" | "forceDelete" | "destroy" | "deleteOrFail" | "deleteQuietly" | "truncate" => Op::Delete,
        "get" | "paginate" | "simplePaginate" | "cursorPaginate" | "exists" | "doesntExist" | "count" | "all"
        | "pluck" | "findMany" | "cursor" | "value" | "sum" | "avg" | "min" | "max" | "chunk" | "chunkById"
        | "each" | "eachById" | "lazy" | "lazyById" => Op::Read,
        _ if FINDS_ONE.contains(&name) => Op::Read,
        _ => return None,
    })
}

pub fn plain_query(source: &Source, node: Node, model: &str) -> RawQuery {
    RawQuery {
        model: model.into(),
        op: Op::Read,
        method: String::new(),
        file: source.rel.clone(),
        line: line(node),
        filters: vec![],
        owner_filters: vec![],
        opaque: false,
        on_loaded_record: false,
        mine: vec![],
        unscoped: false,
        row: None,
    }
}

/// The name of the record in a variable that the function was given.
pub fn row_of_variable(source: &Source, function: Node, name: &str) -> String {
    format!("{}@{}:{}", snake(name), source.rel, function.start_byte())
}

/// The record with this id: `$order->id` is the id of `$order`.
fn of_id(row: &str) -> String {
    row.strip_suffix("->id").unwrap_or(row).to_string()
}

/// `where('id', $x)` or `where('id', '=', $x)`.
fn is_id_filter(source: &Source, link: &Link) -> bool {
    match link.args.as_slice() {
        [column, _] => string(source, *column).is_some_and(|c| c == "id"),
        [column, sign, _] => {
            string(source, *column).is_some_and(|c| c == "id") && string(source, *sign).is_some_and(|s| s == "=")
        }
        _ => false,
    }
}

/// Whether an array element ends up in a record: in a call that writes, or in a
/// variable. Not in validation rules or in an answer.
fn is_stored(source: &Source, element: Node) -> bool {
    let mut current = element.parent();
    while let Some(n) = current {
        match n.kind() {
            "array_creation_expression" | "array_element_initializer" | "argument" | "arguments" => {}
            "assignment_expression" => return true,
            _ => {
                return field(n, "name")
                    .and_then(|x| operation(source.s(x)))
                    .is_some_and(|op| matches!(op, Op::Create | Op::Update));
            }
        }
        current = n.parent();
    }
    false
}

fn is_match_arm(node: Node) -> bool {
    let mut current = node.parent();
    while let Some(n) =
        current.filter(|n| matches!(n.kind(), "parenthesized_expression" | "binary_expression" | "unary_op_expression"))
    {
        current = n.parent();
    }
    current.is_some_and(|n| n.kind() == "match_condition_list")
}

/// Whether a new object goes on to be saved, as far as the function shows. It
/// does not in `(new Invoice)->getTable()`.
fn is_kept(source: &Source, new: Node, body: Node) -> bool {
    let mut current = new;
    while let Some(parent) = current.parent().filter(|p| {
        p.kind() == "parenthesized_expression" || is_member_call(*p) && field(*p, "object") == Some(current)
    }) {
        if is_member_call(parent)
            && field(parent, "name")
                .is_some_and(|n| ["save", "saveOrFail", "saveQuietly", "push"].contains(&source.s(n)))
        {
            return true;
        }
        current = parent;
    }
    // $user = $known ?? new User, $user = $known ?: new User
    while let Some(parent) = current.parent().filter(|p| {
        matches!(p.kind(), "parenthesized_expression" | "conditional_expression") || operator(source, *p) == "??"
    }) {
        current = parent;
    }
    match current.parent() {
        Some(p) if matches!(p.kind(), "assignment_expression" | "augmented_assignment_expression") => {
            let name = field(p, "left").map(|l| source.s(l)).unwrap_or("");
            // Saved here, or handed to something that may save it.
            ["->save", "->push", ")", ","].iter().any(|after| source.s(body).contains(&format!("{name}{after}")))
        }
        Some(p) => p.kind() == "argument" && current == new,
        None => false,
    }
}

/// Whether a longer chain goes on from this call: `Invoice::query()` in `Invoice::query()->first()`.
fn is_continued(call: Node) -> bool {
    let mut current = call;
    while let Some(parent) =
        current.parent().filter(|p| (is_member_call(*p) || is_property(*p)) && field(*p, "object") == Some(current))
    {
        if is_member_call(parent) {
            return true;
        }
        current = parent;
    }
    false
}

fn returned_value<'t>(function: Node<'t>) -> Option<Node<'t>> {
    let body = field(function, "body")?;
    if function.kind() == "arrow_function" {
        return Some(body);
    }
    let last = children(body).into_iter().rfind(|n| n.kind() == "return_statement")?;
    children(last).first().copied()
}

pub fn enclosing_method(source: &Source, node: Node) -> String {
    let mut current = node.parent();
    while let Some(n) = current {
        if n.kind() == "method_declaration" {
            return field(n, "name").map(|x| source.s(x).to_string()).unwrap_or_default();
        }
        current = n.parent();
    }
    "closure".into()
}
