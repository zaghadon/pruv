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
use std::collections::HashSet;
use tree_sitter::Node;

pub const MAX_CALL_DEPTH: usize = 6;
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

/// One function being read.
pub struct Frame<'a> {
    pub source: &'a Source,
    /// The class `$this` belongs to, which may inherit the method.
    pub this: String,
    pub scope: Scope,
    pub depth: usize,
    /// What the caller does with the returned value; see `refusal`.
    pub returned: Option<bool>,
}

pub type Visited = HashSet<(usize, String)>;

/// A call chain read as database queries.
#[derive(Default)]
struct Reading<'a> {
    queries: Vec<RawQuery>,
    /// Status values handed to a create or an update.
    writes: Vec<(Op, String, Node<'a>)>,
    /// Status values a changed or loaded record had to have.
    asks: Vec<(String, Node<'a>)>,
    /// Set when the chain ends with one record.
    result: Option<Held>,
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
                    .or_else(|| ["user", "currentUser", "authUser"].contains(&name).then_some(Held::Me)),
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
                        out.asks.extend(asked.drain(..).map(|v| (current.clone(), v)));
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
                if let ([column, .., value], false) = (link.args.as_slice(), name.contains("Not"))
                    && string(source, *column).is_some_and(|c| is_status_field(&c))
                {
                    asked.push(*value);
                }
                self.read_filter(f, link, pending);
                loaded = false;
                continue;
            }
            let relation = if link.args.is_empty() { self.relation(&current, name) } else { None };
            if let Some(to) = relation {
                let mut next = plain_query(source, links[0].node, &to.model);
                if through_me {
                    next.filters.push("*user".into()); // reached from the current user's own records
                }
                if me && to.owned {
                    next.owner_filters.push("*user".into());
                }
                query = Some(next);
                (model, me) = (Some(to.model), false);
                loaded = link.is_property && !to.many;
                continue;
            }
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
        } else if let Some(column) = string(source, *first) {
            let column = column.rsplit('.').next().unwrap_or("").to_string();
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
                query.filters.push(column);
            }
        } else if link.name == "whereBelongsTo" {
            let held = self.eval(f, *first);
            let named = held.as_ref().and_then(|h| self.model_name(h)).unwrap_or_else(|| plain_name(source, *first));
            query.filters.push(relation_key(&named));
            if held == Some(Held::Me) {
                query.owner_filters.push(relation_key(&named));
            }
        } else {
            query.opaque = true;
        }
    }

    // -------------------------------------------------------------- function bodies

    pub fn read_body(&self, node: Node<'a>, mut f: Frame<'a>, visited: &mut Visited, route: &mut RawRoute) {
        let mut fixed: Vec<String> =
            f.scope.iter().filter(|(_, h)| matches!(h, Held::Values(_))).map(|h| format!("{h:?}")).collect();
        fixed.sort();
        if !visited.insert((node.id(), fixed.concat())) {
            return;
        }
        let Some(body) = field(node, "body") else { return };
        let mut nodes = Vec::new();
        walk(body, &mut |n| nodes.push(n));

        // Learn what each variable holds before reading how it is used.
        for n in &nodes {
            if let ("assignment_expression", Some(left), Some(right)) =
                (n.kind(), field(*n, "left"), field(*n, "right"))
                && left.kind() == "variable_name"
                && let Some(held) = self.eval(&f, right)
            {
                f.scope.insert(f.source.s(left).trim_start_matches('$').into(), held);
            }
        }

        for n in nodes {
            match n.kind() {
                "assignment_expression" => {
                    let (Some(left), Some(right)) = (field(n, "left"), field(n, "right")) else { continue };
                    if let Some(subject) = self.status_of(&f, left) {
                        self.write_status(&f, subject, right, route);
                    }
                }
                "binary_expression" => self.read_comparison(&f, n, route),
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
                    // Read each chain as one query, from its outermost call.
                    if !is_continued(n) {
                        self.record_queries(&f, n, route);
                    }
                }
                _ => {}
            }
        }
    }

    fn record_queries(&self, f: &Frame<'a>, node: Node<'a>, route: &mut RawRoute) {
        let reading = self.read_queries(f, node);
        for (op, model, value) in reading.writes {
            if op == Op::Create {
                for state in self.states(f, value) {
                    route.status_starts.push(RawStatus { subject: model.clone(), state });
                }
            } else {
                self.write_status(f, model, value, route);
            }
        }
        for (model, value) in reading.asks {
            for state in self.states(f, value) {
                route.status_accepts.push(RawStatus { subject: model.clone(), state });
            }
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
        if let [subject, list, ..] = arguments(node).as_slice()
            && let Some(subject) = self.status_of(f, *subject)
        {
            self.accept(f, node, true, subject, self.states(f, *list), route);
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
        match name {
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
                    route.add_call(&subject.map(|m| format!("{m}Policy::{ability}")).unwrap_or(ability));
                }
            }
            // $hold->user->is($request->user())
            "is" | "isNot" => {
                let (Some(on), Some(other)) = (on, args.first()) else { return };
                for (a, b) in [(on, *other), (*other, on)] {
                    if self.eval(f, b) == Some(Held::Me) {
                        let relation = if is_member_call(a) {
                            field(a, "object").zip(field(a, "name").map(|n| source.s(n).to_string()))
                        } else {
                            property(source, a)
                        };
                        if let Some((subject, relation)) = relation.and_then(|(o, r)| Some((self.model_at(f, o)?, r))) {
                            self.guard_owner(f, node, name == "is", subject, relation_key(&relation), route);
                        }
                    }
                }
            }
            // $payment->status->isOpen()
            _ => {
                let Some(subject) = on.and_then(|o| self.status_of(f, o)) else { return };
                if let Some(cases) = self.status_enums.get(&subject).map(|e| self.cases_where(e, name)) {
                    self.accept(f, node, true, subject, cases, route);
                }
            }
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
        let Some(method) = self.method(class, name).filter(|_| f.depth < MAX_CALL_DEPTH) else { return };
        route.add_call(&format!("{}::{name}", last_part(class)));
        let given = named_arguments(f.source, call);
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
            if let Some(held) = held {
                scope.insert(p.name, held);
            }
        }
        let inner = Frame {
            source: method.source,
            this: class.to_string(),
            scope,
            depth: f.depth + 1,
            returned: refusal(f.source, call, f.returned),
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
            if let Some((subject, key)) = self.owner_key(f, a, b) {
                self.guard_owner(f, node, equal, subject, key, route);
            } else if let Some(subject) = self.status_of(f, a) {
                self.accept(f, node, equal, subject, self.states(f, b), route);
            }
        }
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

    /// Notes an ownership check, if it is one: other users have to be turned away.
    fn guard_owner(
        &self,
        f: &Frame<'a>,
        node: Node<'a>,
        equal: bool,
        subject: String,
        key: String,
        route: &mut RawRoute,
    ) {
        if refusal(f.source, node, f.returned) == Some(!equal) {
            let name = format!(
                "{}::{}",
                last_part(&self.enclosing(f.source, node).unwrap_or_default()),
                enclosing_method(f.source, node)
            );
            route.add_call(&name);
            route.owner_guards.push(OwnerSign { subject, key, name, at: f.source.at(node) });
        }
    }

    /// Notes which states the route goes on with.
    fn accept(
        &self,
        f: &Frame<'a>,
        node: Node<'a>,
        equal: bool,
        subject: String,
        states: Vec<String>,
        route: &mut RawRoute,
    ) {
        // An arm of `match (true)` names an outcome, which may as well be a refusal.
        if is_match_arm(node) {
            return;
        }
        let goes_on = match refusal(f.source, node, f.returned) {
            Some(turned_away_when) => equal != turned_away_when,
            None => equal,
        };
        if goes_on {
            route.status_accepts.extend(states.into_iter().map(|state| RawStatus { subject: subject.clone(), state }));
        }
    }

    fn write_status(&self, f: &Frame<'a>, subject: String, value: Node<'a>, route: &mut RawRoute) {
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
    }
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
