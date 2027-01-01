//! The routes, from every file the application loads them from.

use super::handlers::{Frame, Holding, Turned, plain_query, row_of_variable};
use super::index::*;
use super::php::*;
use crate::model::NotRead;
use crate::scan::facts::*;
use crate::scan::names::{singular, snake};
use crate::scan::syntax::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::Node;

const LIVEWIRE: &str = "Livewire page";
const ACTIONS: [(&str, &str); 7] = [
    ("index", "get"),
    ("create", "get"),
    ("store", "post"),
    ("show", "get"),
    ("edit", "get"),
    ("update", "patch"),
    ("destroy", "delete"),
];

#[derive(Clone, Default)]
struct Group {
    prefix: String,
    signed_in: bool,
    by_session: bool,
    controller: Option<String>,
    roles: Vec<String>,
    needs_signature: bool,
    /// A middleware takes care of idempotency keys.
    takes_key: bool,
    /// `can:update,post` as (`update`, `post`).
    abilities: Vec<(String, Option<String>)>,
    /// Middleware that may keep users from records, in code the scan does not read.
    unread: Option<String>,
}

pub struct Reader<'r, 'a> {
    index: &'r Index<'a>,
    sources: &'a [Source],
    facts: &'r mut Facts,
    /// Middleware aliases to full class names or, outside the app, short ones.
    aliases: HashMap<String, String>,
    loaded: HashSet<&'a str>,
    /// Middleware whose name hints at sign-in without settling it.
    unclear: BTreeMap<String, usize>,
}

pub fn read<'a>(index: &Index<'a>, sources: &'a [Source], facts: &mut Facts) {
    let mut reader =
        Reader { index, sources, facts, aliases: HashMap::new(), loaded: HashSet::new(), unclear: BTreeMap::new() };
    reader.read_aliases();
    for source in sources.iter().filter(|s| s.rel == "bootstrap/app.php" || s.rel.contains("Providers/")) {
        reader.read_bootstrap(source);
        reader.read_statements(source, source.tree.root_node(), &Group::default());
    }
    // An app that registers its routes in a way the scan does not know.
    if reader.loaded.is_empty() {
        reader.read_file("routes/api.php", &Group { prefix: "/api".into(), ..Default::default() });
        reader.read_file("routes/web.php", &Group::default());
    }
    reader.report_the_rest();
}

impl<'a> Reader<'_, 'a> {
    // -------------------------------------------------------------- files

    fn read_file(&mut self, rel: &str, group: &Group) {
        if let Some(source) = self.sources.iter().find(|s| s.rel == rel)
            && self.loaded.insert(&source.rel)
        {
            self.read_statements(source, source.tree.root_node(), group);
        }
    }

    /// `->withRouting(web: ..., api: ..., then: ...)`
    fn read_bootstrap(&mut self, source: &'a Source) {
        let mut calls = vec![];
        walk(source.tree.root_node(), &mut |n| {
            if is_member_call(n) && field(n, "name").is_some_and(|x| source.s(x) == "withRouting") {
                calls.push(n);
            }
        });
        for call in calls {
            let args = named_arguments(source, call);
            let named = |name: &str| args.iter().find(|(n, _)| n.as_deref() == Some(name)).map(|(_, v)| *v);
            let prefix = named("apiPrefix").and_then(|v| string(source, v)).unwrap_or("api".into());
            for (kind, prefix) in [("web", String::new()), ("api", join("", &prefix))] {
                let Some(value) = named(kind) else { continue };
                let listed: Vec<Node> = elements(source, value).into_iter().map(|(_, v)| v).collect();
                for file in if listed.is_empty() { vec![value] } else { listed } {
                    if let Some(rel) = file_named(source, file) {
                        self.read_file(&rel, &Group { prefix: prefix.clone(), ..Default::default() });
                    }
                }
            }
            for body in ["then", "using"].iter().filter_map(|n| field(named(n)?, "body")) {
                self.read_statements(source, body, &Group::default());
            }
        }
    }

    fn report_the_rest(&mut self) {
        for source in self.sources.iter().filter(|s| s.rel.contains("routes/") && !self.loaded.contains(s.rel.as_str()))
        {
            let own = !["console.php", "channels.php"].iter().any(|f| source.rel.ends_with(f));
            if own && source.text.contains("Route::") {
                self.facts.questions.push(format!(
                    "{} defines routes, but the scan did not find what loads it. Its routes are not in the binding.",
                    source.rel
                ));
            }
        }
        for (name, count) in std::mem::take(&mut self.unclear) {
            self.facts.questions.push(format!(
                "Middleware `{name}` guards {count} route{}. The scan cannot tell whether it requires sign-in, and took it that it does not. If it does, set `signed_in` on those routes.",
                if count == 1 { "" } else { "s" }
            ));
        }
    }

    // -------------------------------------------------------------- statements

    fn read_statements(&mut self, source: &'a Source, node: Node<'a>, group: &Group) {
        for child in children(node) {
            match (child.kind(), children(child).first()) {
                ("expression_statement", Some(call))
                    if ["require", "include"].iter().any(|k| call.kind().starts_with(k)) =>
                {
                    if let Some(rel) = file_named(source, *call) {
                        self.read_file(&rel, group);
                    }
                }
                ("expression_statement", Some(call)) => self.read_statement(source, *call, group),
                _ => self.read_statements(source, child, group),
            }
        }
    }

    fn read_statement(&mut self, source: &'a Source, node: Node<'a>, group: &Group) {
        let (root, links) = chain(source, node);
        let root = root.map(|r| last_part(source.s(r))).unwrap_or("");
        if !["Route", "Volt"].contains(&root) {
            for link in &links {
                if link.name == "loadRoutesFrom" {
                    if let Some(rel) = link.args.first().and_then(|a| file_named(source, *a)) {
                        self.read_file(&rel, group);
                    }
                } else if root == "$this"
                    && link.name == "routes"
                    && let Some(body) = link.args.first().and_then(|a| field(*a, "body"))
                {
                    self.read_statements(source, body, group);
                }
            }
            return;
        }
        let mut group = group.clone();
        for link in &links {
            match link.name.as_str() {
                "prefix" => {
                    if let Some(p) = link.args.first().and_then(|a| string(source, *a)) {
                        group.prefix = join(&group.prefix, &p);
                    }
                }
                "middleware" => self.add_middleware(source, &link.args, &mut group),
                "withoutMiddleware" => {
                    let mut lifted = Group::default();
                    self.add_middleware(source, &link.args, &mut lifted);
                    group.signed_in &= !lifted.signed_in;
                }
                "can" => {
                    if let Some(ability) = link.args.first().and_then(|a| string(source, *a)) {
                        group.abilities.push((ability, link.args.get(1).and_then(|a| string(source, *a))));
                    }
                }
                "controller" => {
                    group.controller =
                        link.args.first().and_then(|a| self.index.resolve(source, class_text(source, *a)?))
                }
                "group" if link.args.len() > 1 => {
                    for (key, value) in elements(source, link.args[0]) {
                        match key.as_deref() {
                            Some("prefix") => {
                                group.prefix = join(&group.prefix, &string(source, value).unwrap_or_default())
                            }
                            Some("middleware") => self.add_middleware(source, &[value], &mut group),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        for link in &links {
            self.read_verb(source, root, link, &links, &group);
        }
    }

    fn read_verb(&mut self, source: &'a Source, root: &str, link: &Link<'a>, links: &[Link<'a>], group: &Group) {
        let args = &link.args;
        let path = |i: usize| args.get(i).and_then(|a| string(source, *a)).map(|p| join(&group.prefix, &p));
        let shown = |i: usize| path(i).unwrap_or_else(|| format!("{} (computed)", join(&group.prefix, "…")));
        match link.name.as_str() {
            "group" => match args.last().map(|a| (field(*a, "body"), *a)) {
                Some((Some(body), _)) => self.read_statements(source, body, group),
                Some((None, file)) => {
                    if let Some(rel) = file_named(source, file) {
                        self.read_file(&rel, group);
                    }
                }
                None => {}
            },
            "get" | "post" | "put" | "patch" | "delete" => match (path(0), args.get(1)) {
                (Some(path), Some(action)) => self.add_route(source, &link.name, &path, *action, link.node, group),
                (None, Some(_)) => self.skip(
                    "Route with a computed path",
                    &format!("{} {}", link.name.to_uppercase(), shown(0)),
                    source,
                    link.node,
                ),
                _ => {}
            },
            "match" => {
                let verbs = args.first().map(|a| self.index.literals(source, *a)).unwrap_or_default();
                if let (Some(path), Some(action)) = (path(1), args.get(2)) {
                    for verb in verbs {
                        self.add_route(source, &verb, &path, *action, link.node, group);
                    }
                }
            }
            "any" => self.skip("Route for every method", &format!("ANY {}", shown(0)), source, link.node),
            "livewire" => self.skip(LIVEWIRE, &format!("GET {}", shown(0)), source, link.node),
            "route" if root == "Volt" => self.skip(LIVEWIRE, &format!("GET {}", shown(0)), source, link.node),
            "view" | "inertia" if links.len() == 1 || path(0).is_some() => {
                self.skip("Static page", &format!("GET {}", shown(0)), source, link.node)
            }
            "singleton" | "apiSingleton" => self.skip("Singleton resource", &shown(0), source, link.node),
            "apiResource" | "resource" => {
                if let (Some(name), Some(class)) =
                    (args.first().and_then(|a| string(source, *a)), args.get(1).and_then(|a| class_text(source, *a)))
                {
                    self.add_resource(source, &name, class, link, links, group);
                }
            }
            "apiResources" | "resources" => {
                for (name, value) in args.first().map(|a| elements(source, *a)).unwrap_or_default() {
                    if let (Some(name), Some(class)) = (name, class_text(source, value)) {
                        self.add_resource(source, &name, class, link, links, group);
                    }
                }
            }
            _ => {}
        }
    }

    fn skip(&mut self, kind: &str, route: &str, source: &Source, node: Node) {
        self.facts.not_read.push(NotRead { kind: kind.into(), route: route.into(), at: source.at(node) });
    }

    // -------------------------------------------------------------- middleware

    /// Aliases from `->alias([...])` in bootstrap/app.php, or from the older HTTP kernel.
    fn read_aliases(&mut self) {
        for source in self.sources.iter().filter(|s| s.rel == "bootstrap/app.php" || s.rel.ends_with("Http/Kernel.php"))
        {
            walk(source.tree.root_node(), &mut |n| {
                for (alias, value) in elements(source, n) {
                    if let (Some(alias), Some(class)) = (alias, class_text(source, value)) {
                        self.aliases
                            .insert(alias, self.index.resolve(source, class).unwrap_or(last_part(class).into()));
                    }
                }
            });
        }
    }

    fn add_middleware(&mut self, source: &'a Source, args: &[Node<'a>], group: &mut Group) {
        for arg in args {
            if arg.kind() == "array_creation_expression" {
                let inside: Vec<Node> = elements(source, *arg).into_iter().map(|(_, v)| v).collect();
                self.add_middleware(source, &inside, group);
                continue;
            }
            // 'auth:sanctum', Authenticate::class, Role::class.':admin', Authenticate::using('sanctum')
            let text = source.s(*arg);
            let (name, options) = match string(source, *arg) {
                Some(text) => {
                    text.split_once(':').map(|(n, o)| (n.to_string(), o.to_string())).unwrap_or((text, String::new()))
                }
                None => {
                    let (_, links) = chain(source, *arg);
                    let given = links
                        .iter()
                        .find(|l| l.name == "using")
                        .map(|l| l.args.iter().filter_map(|a| string(source, *a)).collect::<Vec<_>>().join(","));
                    let joined = || text.split_once("':").map(|(_, o)| o.trim_end_matches(['\'', '"']).to_string());
                    (text.split("::").next().unwrap_or("").to_string(), given.or_else(joined).unwrap_or_default())
                }
            };
            let class =
                self.aliases.get(&name).cloned().or_else(|| self.index.resolve(source, &name)).unwrap_or(name.clone());
            let short = last_part(&class);
            let extends_auth = self.index.extends(&class, "Authenticate");
            if name == "auth"
                || name.starts_with("auth.") && name != "auth.session"
                || name.ends_with(".auth")
                || extends_auth
                || short.starts_with("Authenticate") && short != "AuthenticateSession"
            {
                group.signed_in = true;
                // `auth` alone is the default guard: the session, unless the app says otherwise.
                group.by_session = !name.ends_with(".auth") && (options.is_empty() || options == "web");
            } else if name == "can" {
                let (ability, on) =
                    options.split_once(',').map(|(a, o)| (a, Some(o.to_string()))).unwrap_or((&options, None));
                group.abilities.push((ability.to_string(), on));
            } else if snake(short).split('_').any(|w| w == "role" || w == "roles") {
                group.roles = options.split([',', '|']).map(str::to_string).filter(|r| !r.is_empty()).collect();
            } else if name == "signed" || short == "ValidateSignature" {
                group.needs_signature = true;
            } else if short.to_lowercase().contains("idempoten") || name.contains("idempoten") {
                group.takes_key = true;
            } else if !["throttle", "guest", "auth.session"].contains(&name.as_str())
                && short.to_lowercase().contains("auth")
            {
                *self.unclear.entry(name).or_default() += 1;
            } else if self.may_guard(&class, &name) {
                group.unread = Some(format!("the middleware `{name}`"));
            }
        }
    }

    /// Whether a middleware may turn users away from records. The application's own
    /// does if it can refuse and looks at a record, a key or a permission. Of any
    /// other, only the name is known.
    fn may_guard(&self, class: &str, name: &str) -> bool {
        const FRAMEWORK: [&str; 8] =
            ["throttle", "guest", "auth.session", "verified", "web", "api", "bindings", "password.confirm"];
        match self.index.classes.get(class) {
            Some(own) => {
                let text = own.source.s(own.node);
                let any = |words: &[&str]| words.iter().any(|w| text.contains(w));
                any(&["abort", "403", "404", "deny", "Forbidden", "Exception"])
                    && any(&["route(", "parameter(", "_id", "Gate::", "can(", "cannot(", "tenant", "team", "::find"])
            }
            None => {
                let words = snake(last_part(name)).replace(['.', '-'], "_");
                let hints = ["tenant", "tenancy", "team", "permission", "ability", "owner", "owns", "access", "scope"];
                !FRAMEWORK.contains(&name) && words.split('_').any(|w| hints.contains(&w))
            }
        }
    }

    /// `$this->middleware('auth')->only('store')` in a constructor, `middleware()` on
    /// `HasMiddleware` controllers, and `#[Middleware('auth')]`.
    fn add_controller_middleware(&mut self, class: &str, action: &str, group: &mut Group) {
        let index = self.index;
        let mut found: Vec<(&'a Source, Vec<Node<'a>>, bool)> = vec![];
        let picks = |source: &'a Source, only: Option<Vec<Node<'a>>>, except: Option<Vec<Node<'a>>>| {
            let names =
                |list: Vec<Node<'a>>| list.iter().any(|n| index.literals(source, *n).iter().any(|a| a == action));
            only.is_none_or(names) && !except.is_some_and(names)
        };
        if let Some(constructor) = index.method(class, "__construct") {
            let source = constructor.source;
            walk(constructor.node, &mut |n| {
                if n.kind() == "expression_statement" {
                    let Some((Some(root), links)) = children(n).first().map(|c| chain(source, *c)) else { return };
                    if source.s(root) == "$this" && links.first().is_some_and(|l| l.name == "middleware") {
                        let named = |name: &str| links.iter().find(|l| l.name == name).map(|l| l.args.clone());
                        found.push((source, links[0].args.clone(), picks(source, named("only"), named("except"))));
                    }
                }
            });
        }
        if let Some(list) = index
            .method(class, "middleware")
            .and_then(|m| Some((m.source, first(m.node, &["array_creation_expression"])?)))
        {
            for (_, item) in elements(list.0, list.1) {
                if item.kind() == "object_creation_expression" {
                    let args = named_arguments(list.0, item);
                    let named =
                        |name: &str| args.iter().find(|(n, _)| n.as_deref() == Some(name)).map(|(_, v)| vec![*v]);
                    let given = args.first().map(|(_, v)| vec![*v]).unwrap_or_default();
                    found.push((list.0, given, picks(list.0, named("only"), named("except"))));
                } else {
                    found.push((list.0, vec![item], true));
                }
            }
        }
        let holders = [
            index.classes.get(class).map(|c| (c.source, c.node)),
            index.method(class, action).map(|m| (m.source, m.node)),
        ];
        for (source, node) in holders.into_iter().flatten() {
            let Some(attributes) = field(node, "attributes") else { continue };
            walk(attributes, &mut |n| {
                if n.kind() == "attribute"
                    && children(n).first().is_some_and(|c| last_part(source.s(*c)) == "Middleware")
                {
                    let args = field(n, "parameters").map(children).unwrap_or_default();
                    found.push((source, args.iter().filter_map(|a| children(*a).last().copied()).collect(), true));
                }
            });
        }
        for (source, args, _) in found.into_iter().filter(|(.., applies)| *applies) {
            self.add_middleware(source, &args, group);
        }
    }

    // -------------------------------------------------------------- one route

    fn add_resource(
        &mut self,
        source: &'a Source,
        name: &str,
        class: &str,
        link: &Link<'a>,
        links: &[Link<'a>],
        group: &Group,
    ) {
        let index = self.index;
        let list = |method: &str| {
            links
                .iter()
                .find(|l| l.name == method)
                .map(|l| l.args.iter().flat_map(|a| index.literals(source, *a)).collect::<Vec<_>>())
        };
        let (only, except) = (list("only"), list("except"));
        let shallow = links.iter().any(|l| l.name == "shallow");
        let mut renamed: HashMap<String, String> = HashMap::new();
        for l in links {
            match (l.name.as_str(), l.args.as_slice()) {
                ("parameters", [array, ..]) => renamed
                    .extend(elements(source, *array).into_iter().filter_map(|(k, v)| Some((k?, string(source, v)?)))),
                ("parameter", [from, to, ..]) => renamed.extend(string(source, *from).zip(string(source, *to))),
                _ => {}
            }
        }
        let parameter =
            |part: &str| format!("{{{}}}", renamed.get(part).cloned().unwrap_or_else(|| singular(&snake(part))));
        // `library/loans` puts `loans` under a fixed prefix.
        let (folder, name) = name.rsplit_once('/').unwrap_or(("", name));
        // `projects.invoices` nests: /projects/{project}/invoices/{invoice}
        let parts: Vec<&str> = name.split('.').collect();
        let last = parts[parts.len() - 1];
        let root = join(&group.prefix, folder);
        let mut base = root.clone();
        for (i, part) in parts.iter().enumerate() {
            base = join(&base, part);
            if i + 1 < parts.len() {
                base = join(&base, &parameter(part));
            }
        }
        let one = join(&if shallow { join(&root, last) } else { base.clone() }, &parameter(last));
        let Some(class) = index.resolve(source, class) else {
            self.facts.questions.push(format!(
                "{base} ({}): the controller was not found in the application's code.",
                source.at(link.node)
            ));
            return;
        };
        for (action, method) in ACTIONS {
            let has_page = link.name == "resource" || link.name == "resources" || !["create", "edit"].contains(&action);
            let wanted = has_page
                && only.as_ref().is_none_or(|o| o.iter().any(|a| a == action))
                && !except.as_ref().is_some_and(|e| e.iter().any(|a| a == action));
            let path = match action {
                "index" | "store" => base.clone(),
                "create" => join(&base, "create"),
                "edit" => join(&one, "edit"),
                _ => one.clone(),
            };
            if wanted && index.method(&class, action).is_some() {
                self.push_route(method, &path, Some((&class, action)), source, link.node, group);
            }
        }
    }

    fn add_route(
        &mut self,
        source: &'a Source,
        method: &str,
        path: &str,
        action: Node<'a>,
        node: Node<'a>,
        group: &Group,
    ) {
        if matches!(action.kind(), "anonymous_function" | "arrow_function") {
            self.push_route(method, path, None, source, action, group);
            return;
        }
        let resolve = |n: Node| self.index.resolve(source, class_text(source, n)?);
        let (class, name) = match action.kind() {
            "array_creation_expression" => {
                let parts = elements(source, action);
                (parts.first().and_then(|(_, c)| resolve(*c)), parts.get(1).and_then(|(_, m)| string(source, *m)))
            }
            "string" => match string(source, action).unwrap_or_default().split_once('@') {
                Some((c, m)) => (self.index.by_short_name(last_part(c)).cloned(), Some(m.to_string())),
                None => (group.controller.clone(), string(source, action)),
            },
            _ => (resolve(action), Some("__invoke".into())),
        };
        let label = format!("{} {path}", method.to_uppercase());
        let Some((class, name)) = class.zip(name) else {
            self.facts
                .questions
                .push(format!("{label} ({}): the handler was not found in the application's code.", source.at(node)));
            return;
        };
        if self.index.method(&class, &name).is_some() {
            self.push_route(method, path, Some((&class, &name)), source, node, group);
        } else if self.index.method(&class, "render").is_some() || self.index.extends(&class, "Component") {
            self.skip(LIVEWIRE, &label, source, node);
        } else {
            self.facts.questions.push(format!(
                "{label} ({}): {} has no method `{name}`.",
                source.at(node),
                last_part(&class)
            ));
        }
    }

    /// `handler` is a class and method, or nothing for a closure at `node`.
    fn push_route(
        &mut self,
        method: &str,
        path: &str,
        handler: Option<(&str, &str)>,
        source: &'a Source,
        node: Node<'a>,
        group: &Group,
    ) {
        let index = self.index;
        let mut group = group.clone();
        let (source, node, this, label) = match handler {
            Some((class, name)) => {
                let Some(found) = index.method(class, name) else { return };
                self.add_controller_middleware(class, name, &mut group);
                (found.source, found.node, class.to_string(), format!("{}::{name}", last_part(class)))
            }
            None => (source, node, String::new(), "closure".into()),
        };
        let mut route = RawRoute {
            method: method.to_uppercase(),
            file: source.rel.clone(),
            line: line(node),
            handler: label,
            signed_in: group.signed_in,
            by_session: group.by_session,
            roles: group.roles,
            needs_signature: group.needs_signature,
            unread_guard: group.unread,
            ..Default::default()
        };
        if group.takes_key {
            route.add_header("idempotency-key");
        }
        // {post:slug} and {post?} both name the parameter `post`.
        let mut segments: Vec<String> = vec![];
        for segment in path.split('/') {
            let Some(inside) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                segments.push(segment.to_string());
                continue;
            };
            let (name, key) = inside
                .trim_end_matches('?')
                .split_once(':')
                .map(|(n, k)| (n, Some(k)))
                .unwrap_or((inside.trim_end_matches('?'), None));
            route.param_keys.extend(key.map(|k| (name.to_string(), k.to_string())));
            segments.push(format!("{{{name}}}"));
        }
        route.path = segments.join("/");
        let names: Vec<&str> = segments.iter().filter_map(|s| s.strip_prefix('{')?.strip_suffix('}')).collect();

        let mut scope = Scope::new();
        let mut forms = vec![];
        for p in parameters(source, node) {
            let Some(held) = index.typed(source, &p.kind) else { continue };
            match &held {
                // Route model binding: Laravel loads the record by its key alone.
                Held::Model(model) => {
                    if let Some(name) = names.iter().find(|n| snake(n) == snake(&p.name)) {
                        route.typed_params.push((name.to_string(), model.clone()));
                        route.queries.push(RawQuery {
                            method: "route binding".into(),
                            row: Some(row_of_variable(source, node, &p.name)),
                            ..plain_query(source, node, model)
                        });
                    }
                }
                Held::Object(class) if index.method(class, "rules").is_some() => forms.push(class.clone()),
                _ => {}
            }
            scope.insert(p.name, held);
        }
        for (ability, on) in group.abilities {
            let row = on.as_ref().map(|o| row_of_variable(source, node, o));
            let model = on.and_then(|o| Some(route.typed_params.iter().find(|(n, _)| *n == o)?.1.clone()));
            let rule = model.map(|m| format!("{m}Policy::{ability}")).unwrap_or(ability);
            route.add_call(&rule);
            let (class, ability) = rule.split_once("::").unwrap_or(("", &rule));
            if index.by_short_name(class).is_none_or(|c| index.method(c, ability).is_none()) {
                route.unread_guard.get_or_insert(format!("`{rule}` ({}:{})", route.file, route.line));
            }
            route.gates.push((rule, row));
        }
        let mut visited = Visited::default();
        for form in forms {
            if let Some(rules) = index.method(&form, "rules") {
                index.read_form_rules(rules.source, rules.node, &mut route);
            }
            if let Some(check) = index.method(&form, "authorize") {
                let frame = Frame {
                    source: check.source,
                    this: form.clone(),
                    scope: scope.clone(),
                    depth: 1,
                    function: check.node,
                    returned: Some(Turned {
                        when: false,
                        parts: vec![],
                        refused: None,
                        by_role: true,
                        by_status: true,
                    }),
                    hold: Holding::default(),
                };
                index.read_body(check.node, frame, &mut visited, &mut route);
            }
        }
        index.read_body(
            node,
            Frame { source, this, scope, depth: 0, function: node, returned: None, hold: Holding::default() },
            &mut visited,
            &mut route,
        );
        self.facts.routes.push(route);
    }
}

/// The application file an expression names: `__DIR__.'/../routes/web.php'`, `base_path('routes/api.php')`.
fn file_named(source: &Source, node: Node) -> Option<String> {
    let mut path = None;
    walk(node, &mut |n| {
        if let Some(text) = string(source, n).filter(|t| t.ends_with(".php")) {
            path = Some(text);
        }
    });
    let path = path?;
    let mut parts: Vec<&str> = vec![];
    if source.s(node).contains("__DIR__") {
        parts.extend(source.rel.split('/'));
        parts.pop();
    }
    for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    Some(parts.join("/"))
}
