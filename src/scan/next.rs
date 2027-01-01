//! Next.js App Router with Prisma.

use super::facts::*;
use super::names::{names_model, snake};
use super::syntax::*;
use crate::model::{Field, FieldType};
use anyhow::{Result, bail};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tree_sitter::Node;

const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];
const MAX_CALL_DEPTH: usize = 3;

static SIGN_IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(auth|currentUser|validateRequest|(get|require|with|load|fetch|ensure|assert|verify|check)\w*(user|auth|session|principal|login)\w*)$").unwrap()
});
static BODY_READER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)json|body|parse|valid").unwrap());

pub fn detect(root: &Path) -> bool {
    let manifest = std::fs::read_to_string(root.join("package.json")).unwrap_or_default();
    manifest.contains("\"next\"")
}

pub fn scan(root: &Path, files: &[PathBuf]) -> Result<Facts> {
    let mut facts = Facts::default();
    let schema: Vec<&PathBuf> = files.iter().filter(|f| f.extension().is_some_and(|e| e == "prisma")).collect();
    if schema.is_empty() {
        bail!("this looks like a Next.js app, but it has no Prisma schema. Other data layers are not supported yet");
    }
    let mut enums = HashMap::new();
    for file in schema {
        read_schema(root, file, &mut facts, &mut enums)?;
    }
    for model in &mut facts.models {
        for field in &model.fields {
            if is_status_field(&field.name) && !field.values.is_empty() {
                model.states = field.values.clone();
            }
        }
    }

    let tsx = tree_sitter_typescript::LANGUAGE_TSX.into();
    let ts = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
    let mut sources = Vec::new();
    for file in files {
        let Some(ext) = file.extension().and_then(|e| e.to_str()) else { continue };
        let language = match ext {
            "ts" | "mts" => &ts,
            "tsx" | "js" | "jsx" | "mjs" => &tsx,
            _ => continue,
        };
        sources.push(Source::parse(root, file, language)?);
    }

    let index = Index::build(&sources, &facts.models, enums);
    for source in &sources {
        index.find_owner_signs(source, &mut facts);
        if let Some(path) = route_path(&source.rel) {
            index.read_routes(source, &path, &mut facts);
        }
        let head = source.text.trim_start();
        if head.starts_with("\"use server\"") || head.starts_with("'use server'") {
            facts.questions.push(format!("{} holds server actions. Server actions are not checked yet.", source.rel));
        }
        if source.rel.contains("pages/api/") {
            facts
                .questions
                .push(format!("{} is a Pages Router endpoint. Only App Router handlers are checked.", source.rel));
        }
    }
    Ok(facts)
}

/// `src/app/(shop)/api/invoices/[id]/route.ts` becomes `/api/invoices/{id}`.
fn route_path(rel: &str) -> Option<String> {
    let (dir, file) = rel.rsplit_once('/')?;
    if !matches!(file, "route.ts" | "route.js" | "route.tsx" | "route.mjs") {
        return None;
    }
    let inside = match dir.find("app/") {
        Some(i) if i == 0 || dir.as_bytes()[i - 1] == b'/' => &dir[i + 4..],
        _ if dir == "app" || dir.ends_with("/app") => "",
        _ => return None,
    };
    let mut path = String::new();
    for part in inside.split('/').filter(|p| !p.is_empty()) {
        if part.starts_with('(') || part.starts_with('@') {
            continue;
        }
        path.push('/');
        match part.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
            Some(name) => path.push_str(&format!("{{{}}}", name.trim_matches(['[', ']', '.']))),
            None => path.push_str(part),
        }
    }
    Some(if path.is_empty() { "/".into() } else { path })
}

// ------------------------------------------------------------------ schema

fn read_schema(root: &Path, file: &Path, facts: &mut Facts, enums: &mut HashMap<String, Vec<String>>) -> Result<()> {
    let text = std::fs::read_to_string(file)?;
    let rel = file.strip_prefix(root).unwrap_or(file).to_string_lossy().replace('\\', "/");
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(model|enum)\s+(\w+)\s*\{").unwrap());
    static RELATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\w+\s+(\w+)\??\s+@relation\(.*?fields:\s*\[\s*(\w+)\s*\]").unwrap());
    static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"@@map\("([^"]+)"\)"#).unwrap());
    static COLUMN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\w+)\s+(\w+)(\[\])?(\?)?(.*)$").unwrap());

    let lines: Vec<&str> = text.lines().collect();
    let blocks: Vec<(usize, String, String, Vec<&str>)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let found = BLOCK.captures(l)?;
            let body = lines[i + 1..].iter().take_while(|l| l.trim() != "}").copied().collect();
            Some((i + 1, found[1].to_string(), found[2].to_string(), body))
        })
        .collect();

    for (_, kind, name, body) in &blocks {
        if kind == "enum" {
            let values = body
                .iter()
                .filter_map(|l| l.split_whitespace().next())
                .filter(|w| !w.starts_with("//") && !w.starts_with("@@"))
                .map(str::to_string)
                .collect();
            enums.insert(name.clone(), values);
        }
    }
    for (at, kind, name, body) in &blocks {
        if kind != "model" {
            continue;
        }
        let mut model =
            RawModel { name: name.clone(), table: name.clone(), at: format!("{rel}:{at}"), ..Default::default() };
        for line in body {
            let code = line.split("//").next().unwrap_or("");
            if let Some(found) = TABLE.captures(code) {
                model.table = found[1].to_string();
            }
            if code.trim_start().starts_with("@@") {
                continue;
            }
            let Some(found) = COLUMN.captures(code) else { continue };
            let (column, kind, rest) = (&found[1], &found[2], &found[5]);
            let values = enums.get(kind).cloned().unwrap_or_default();
            let kind = match kind {
                "Int" | "BigInt" => FieldType::Int,
                "Float" | "Decimal" => FieldType::Decimal,
                "String" if rest.contains("@db.Uuid") || rest.contains("uuid(") => FieldType::Uuid,
                "String" => FieldType::Text,
                "Boolean" => FieldType::Bool,
                "DateTime" => FieldType::Date,
                "Json" => FieldType::Json,
                _ if !values.is_empty() => FieldType::Text,
                _ => continue, // a relation
            };
            let has_default = rest.contains("@default") || rest.contains("@updatedAt");
            model.fields.push(Field {
                name: snake(column),
                kind,
                required: found.get(4).is_none() && found.get(3).is_none() && !has_default,
                references: None,
                values,
            });
        }
        for line in body {
            if let Some(found) = RELATION.captures(line) {
                let key = snake(&found[2]);
                if let Some(field) = model.fields.iter_mut().find(|f| f.name == key) {
                    field.references = Some(found[1].to_string());
                }
            }
        }
        facts.models.push(model);
    }
    Ok(())
}

// ------------------------------------------------------------------ code

#[derive(Clone, Copy)]
struct Function<'a> {
    source: &'a Source,
    node: Node<'a>,
}

struct Index<'a> {
    functions: HashMap<String, Vec<Function<'a>>>,
    /// Request schemas by variable name.
    schemas: HashMap<String, Vec<RawBody>>,
    /// `Status.OPEN` or `OPEN` to its string.
    constants: HashMap<String, String>,
    models: Vec<String>,
}

const FUNCTION_KINDS: [&str; 4] =
    ["function_declaration", "arrow_function", "function_expression", "method_definition"];

impl<'a> Index<'a> {
    fn build(sources: &'a [Source], models: &[RawModel], enums: HashMap<String, Vec<String>>) -> Index<'a> {
        let mut index = Index {
            functions: HashMap::new(),
            schemas: HashMap::new(),
            constants: HashMap::new(),
            models: models.iter().map(|m| m.name.clone()).collect(),
        };
        for (name, values) in enums {
            for value in values {
                index.constants.insert(format!("{name}.{value}"), value);
            }
        }
        for source in sources {
            walk(source.tree.root_node(), &mut |node| match node.kind() {
                "function_declaration" | "method_definition" => {
                    if let Some(name) = field(node, "name") {
                        index.functions.entry(source.s(name).into()).or_default().push(Function { source, node });
                    }
                }
                "variable_declarator" => {
                    let (Some(name), Some(value)) = (field(node, "name"), field(node, "value")) else { return };
                    if name.kind() == "identifier" {
                        index.read_variable(source, source.s(name), value);
                    }
                }
                "enum_declaration" => {
                    let Some(name) = field(node, "name") else { return };
                    walk(node, &mut |n| {
                        if n.kind() == "enum_assignment"
                            && let (Some(k), Some(v)) = (field(n, "name"), field(n, "value"))
                            && let Some(v) = string(source, v)
                        {
                            index.constants.insert(format!("{}.{}", source.s(name), source.s(k)), v);
                        }
                    });
                }
                _ => {}
            });
        }
        index
    }

    fn read_variable(&mut self, source: &'a Source, name: &str, value: Node<'a>) {
        let value = unwrap(value);
        match value.kind() {
            "arrow_function" | "function_expression" => {
                self.functions.entry(name.into()).or_default().push(Function { source, node: value });
            }
            "string" => {
                if let Some(text) = string(source, value) {
                    self.constants.insert(name.into(), text);
                }
            }
            "object" => {
                for (key, value) in pairs(source, value) {
                    if let Some(text) = value.and_then(|v| string(source, v)) {
                        self.constants.insert(format!("{name}.{key}"), text);
                    }
                }
            }
            "call_expression" => {
                let mut fields = Vec::new();
                read_zod(source, value, &mut fields);
                if !fields.is_empty() {
                    self.schemas.insert(name.into(), fields);
                } else if let Some(inner) =
                    field(value, "arguments").and_then(|a| first(a, &["arrow_function", "function_expression"]))
                {
                    // A wrapped function: cache(async () => ...), withAuth(async (req) => ...).
                    self.functions.entry(name.into()).or_default().push(Function { source, node: inner });
                }
            }
            _ => {}
        }
    }

    fn read_routes(&self, source: &'a Source, path: &str, facts: &mut Facts) {
        for node in children(source.tree.root_node()) {
            if node.kind() != "export_statement" {
                continue;
            }
            let Some(declaration) = field(node, "declaration") else { continue };
            let mut found: Vec<(String, Node<'a>, Option<String>)> = Vec::new();
            if declaration.kind() == "function_declaration" {
                if let Some(name) = field(declaration, "name") {
                    found.push((source.s(name).into(), declaration, None));
                }
            } else {
                for d in children(declaration) {
                    let (Some(name), Some(value)) = (field(d, "name"), field(d, "value")) else { continue };
                    let value = unwrap(value);
                    let wrapper = field(value, "function").map(|f| source.s(f).to_string());
                    if let Some(inner) = first(value, &["arrow_function", "function_expression"]) {
                        found.push((source.s(name).into(), inner, wrapper));
                    } else if METHODS.contains(&source.s(name)) {
                        facts.questions.push(format!(
                            "{} {path}: the handler is built by another function and was not followed.",
                            source.s(name)
                        ));
                    }
                }
            }
            for (name, function, wrapper) in found {
                if !METHODS.contains(&name.as_str()) {
                    continue;
                }
                let mut route = RawRoute {
                    method: name.clone(),
                    path: path.to_string(),
                    file: source.rel.clone(),
                    line: line(node),
                    handler: name,
                    signed_in: wrapper.is_some_and(|w| SIGN_IN.is_match(&w) || w.to_lowercase().contains("auth")),
                    ..Default::default()
                };
                let mut visited = HashSet::new();
                self.read_function(
                    Function { source, node: function },
                    HashSet::new(),
                    0,
                    &mut visited,
                    &mut route,
                    facts,
                );
                facts.routes.push(route);
            }
        }
    }

    fn read_function(
        &self,
        function: Function<'a>,
        mut bodies: HashSet<String>,
        depth: usize,
        visited: &mut HashSet<usize>,
        route: &mut RawRoute,
        facts: &mut Facts,
    ) {
        if !visited.insert(function.node.id()) {
            return;
        }
        let source = function.source;
        let params = parameter_names(source, function.node);
        let Some(body) = field(function.node, "body") else { return };

        let mut nodes = Vec::new();
        walk(body, &mut |n| nodes.push(n));
        for node in nodes {
            match node.kind() {
                "variable_declarator" => {
                    let (Some(name), Some(value)) = (field(node, "name"), field(node, "value")) else { continue };
                    if !self.is_body(source, value, &params, &bodies, route) {
                        continue;
                    }
                    if name.kind() == "identifier" {
                        bodies.insert(source.s(name).into());
                    } else if name.kind() == "object_pattern" {
                        for part in children(name) {
                            let key = match part.kind() {
                                "shorthand_property_identifier_pattern" => source.s(part),
                                "pair_pattern" => field(part, "key").map(|k| source.s(k)).unwrap_or(""),
                                "object_assignment_pattern" => field(part, "left").map(|k| source.s(k)).unwrap_or(""),
                                _ => "",
                            };
                            if key == "data" {
                                bodies.insert("data".into());
                            } else if !key.is_empty() && !["success", "error"].contains(&key) {
                                route.add_body(RawBody { name: key.into(), ..Default::default() });
                            }
                        }
                    }
                }
                "member_expression" => {
                    let (Some(object), Some(property)) = (field(node, "object"), field(node, "property")) else {
                        continue;
                    };
                    let object = unwrap(object);
                    let direct = object.kind() == "identifier" && bodies.contains(source.s(object));
                    let parsed = object.kind() == "member_expression"
                        && field(object, "property").is_some_and(|p| source.s(p) == "data")
                        && field(object, "object").is_some_and(|o| bodies.contains(source.s(unwrap(o))));
                    let name = source.s(property);
                    let is_method = node
                        .parent()
                        .is_some_and(|p| p.kind() == "call_expression" && field(p, "function") == Some(node));
                    if (direct || parsed) && !is_method && !["data", "success", "error"].contains(&name) {
                        route.add_body(RawBody { name: name.into(), ..Default::default() });
                    }
                }
                "binary_expression" => self.read_comparison(source, node, route),
                "call_expression" => {
                    self.read_call(source, node, &bodies, depth, visited, route, facts);
                }
                _ => {}
            }
        }
    }

    /// Whether an expression is the parsed request body. Adds the fields of a
    /// request schema when one is applied.
    fn is_body(
        &self,
        source: &Source,
        value: Node,
        params: &[String],
        bodies: &HashSet<String>,
        route: &mut RawRoute,
    ) -> bool {
        let value = unwrap(value);
        match value.kind() {
            "identifier" => bodies.contains(source.s(value)),
            "member_expression" => {
                field(value, "property").is_some_and(|p| source.s(p) == "data")
                    && field(value, "object").is_some_and(|o| bodies.contains(source.s(o)))
            }
            "call_expression" => {
                let Some(function) = field(value, "function") else { return false };
                let args = field(value, "arguments").map(children).unwrap_or_default();
                if function.kind() == "member_expression" {
                    let object = field(function, "object").map(|o| source.s(unwrap(o))).unwrap_or("");
                    let property = field(function, "property").map(|p| source.s(p)).unwrap_or("");
                    if property == "json"
                        && (params.iter().any(|p| p == object) || ["req", "request"].contains(&object))
                    {
                        return true;
                    }
                    if property.to_lowercase().contains("parse")
                        && let Some(fields) = self.schemas.get(object)
                    {
                        for f in fields {
                            route.add_body(f.clone());
                        }
                        return true;
                    }
                }
                let takes_request = args.iter().any(|a| {
                    let a = unwrap(*a);
                    params.iter().any(|p| p == source.s(a))
                        || source.s(a).contains(".json()")
                        || bodies.contains(source.s(a))
                });
                let reads = BODY_READER.is_match(source.s(function));
                if takes_request && reads {
                    for arg in &args {
                        if let Some(fields) = self.schemas.get(source.s(*arg)) {
                            for f in fields {
                                route.add_body(f.clone());
                            }
                        }
                    }
                }
                takes_request && reads
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read_call(
        &self,
        source: &'a Source,
        node: Node<'a>,
        bodies: &HashSet<String>,
        depth: usize,
        visited: &mut HashSet<usize>,
        route: &mut RawRoute,
        facts: &mut Facts,
    ) {
        let Some(function) = field(node, "function") else { return };
        let args = field(node, "arguments").map(children).unwrap_or_default();

        if function.kind() == "member_expression" {
            let property = field(function, "property").map(|p| source.s(p)).unwrap_or("");
            let Some(object) = field(function, "object").map(unwrap) else { return };
            if let Some(op) = prisma_op(property)
                && let Some(model) = self.prisma_model(source, object)
            {
                self.read_query(source, node, model, op, property, args.first().copied(), bodies, route);
                return;
            }
            if property == "get" && source.s(object).trim_end_matches("()").to_lowercase().ends_with("headers") {
                if let Some(name) = args.first().and_then(|a| string(source, *a)) {
                    route.add_header(&name);
                }
                return;
            }
            // ["open", "draft"].includes(invoice.status)
            if property == "includes" && object.kind() == "array" {
                if let Some((subject, _)) = args.first().and_then(|a| status_member(source, *a)) {
                    for state in children(object).into_iter().flat_map(|c| self.literals(source, c)) {
                        route.status_accepts.push(RawStatus { subject: subject.clone(), state });
                    }
                }
                return;
            }
            self.follow(source, property, &args, bodies, depth, visited, route, facts, true);
        } else if function.kind() == "identifier" {
            let name = source.s(function);
            route.add_call(name);
            if SIGN_IN.is_match(name) {
                route.signed_in = true;
                return;
            }
            self.follow(source, name, &args, bodies, depth, visited, route, facts, false);
        }
    }

    /// Reads a called function as if it were written inline.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        &self,
        source: &Source,
        name: &str,
        args: &[Node],
        bodies: &HashSet<String>,
        depth: usize,
        visited: &mut HashSet<usize>,
        route: &mut RawRoute,
        facts: &mut Facts,
        is_method: bool,
    ) {
        if depth >= MAX_CALL_DEPTH || METHODS.contains(&name) {
            return;
        }
        let Some(candidates) = self.functions.get(name) else { return };
        let target =
            candidates.iter().find(|f| !is_method && f.source.rel == source.rel).or(match candidates.as_slice() {
                [only] => Some(only),
                _ => None,
            });
        let Some(target) = target else { return };
        if is_method {
            route.add_call(name);
        }
        let mut inner = HashSet::new();
        for (param, arg) in parameter_names(target.source, target.node).iter().zip(args) {
            if bodies.contains(source.s(unwrap(*arg))) {
                inner.insert(param.clone());
            }
        }
        self.read_function(*target, inner, depth + 1, visited, route, facts);
    }

    /// `prisma.invoice` or `tx.invoice`, when `invoice` is a model.
    fn prisma_model(&self, source: &Source, object: Node) -> Option<String> {
        let property = field(object, "property")?;
        let name = source.s(property);
        self.models
            .iter()
            .find(|m| {
                let mut chars = m.chars();
                chars.next().is_some_and(|c| {
                    name.starts_with(&c.to_lowercase().to_string()) && name[c.len_utf8()..] == *chars.as_str()
                })
            })
            .cloned()
    }

    #[allow(clippy::too_many_arguments)]
    fn read_query(
        &self,
        source: &Source,
        node: Node,
        model: String,
        op: Op,
        method: &str,
        arg: Option<Node>,
        bodies: &HashSet<String>,
        route: &mut RawRoute,
    ) {
        let mut query = RawQuery {
            model: model.clone(),
            op,
            method: method.into(),
            file: source.rel.clone(),
            line: line(node),
            filters: vec![],
            owner_filters: vec![],
            opaque: arg.is_some_and(|a| a.kind() != "object"),
            on_loaded_record: false,
        };
        for (key, value) in arg.map(|a| pairs(source, a)).unwrap_or_default() {
            match key.as_str() {
                "where" => match value.map(unwrap) {
                    Some(v) if v.kind() == "object" => {
                        read_filters(source, v, &mut query);
                        for (k, v) in pairs(source, v) {
                            if let (true, Some(v)) = (is_status_field(&k), v) {
                                for state in self.literals(source, v) {
                                    route.status_accepts.push(RawStatus { subject: model.clone(), state });
                                }
                            }
                        }
                    }
                    _ => query.opaque = true,
                },
                "data" | "create" | "update" => {
                    let Some(value) = value.map(unwrap) else { continue };
                    for (k, v) in pairs(source, value) {
                        if !is_status_field(&k) {
                            continue;
                        }
                        let states = v.map(|v| self.literals(source, v)).unwrap_or_default();
                        if states.is_empty() {
                            let from_body = v.is_none_or(|v| {
                                let text = source.s(v);
                                bodies.iter().any(|b| text.starts_with(&format!("{b}.")))
                            });
                            route.status_from_request |= from_body && op != Op::Create;
                        }
                        if op != Op::Create {
                            for state in states {
                                route.status_writes.push(RawStatus { subject: model.clone(), state });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        route.queries.push(query);
    }

    fn read_comparison(&self, source: &Source, node: Node, route: &mut RawRoute) {
        let op = operator(source, node);
        if !["===", "!==", "==", "!="].contains(&op) {
            return;
        }
        let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else { return };
        for (a, b) in [(left, right), (right, left)] {
            let Some((subject, _)) = status_member(source, a) else { continue };
            if op.starts_with('=') && leads_to_refusal(node) {
                continue; // `if (x.status === "paid") return conflict()` rules the state out.
            }
            for state in self.literals(source, b) {
                route.status_accepts.push(RawStatus { subject: subject.clone(), state });
            }
        }
    }

    /// The strings an expression can evaluate to, as far as they are written out.
    fn literals(&self, source: &Source, node: Node) -> Vec<String> {
        let node = unwrap(node);
        match node.kind() {
            "string" => string(source, node).into_iter().collect(),
            "ternary_expression" => ["consequence", "alternative"]
                .iter()
                .filter_map(|f| field(node, f))
                .flat_map(|n| self.literals(source, n))
                .collect(),
            "identifier" | "member_expression" => self.constants.get(source.s(node)).cloned().into_iter().collect(),
            _ => vec![],
        }
    }

    /// Looks for `project.ownerId === user.id` and role comparisons anywhere in a file.
    fn find_owner_signs(&self, source: &'a Source, facts: &mut Facts) {
        walk(source.tree.root_node(), &mut |node| {
            if node.kind() == "call_expression" {
                let Some(function) = field(node, "function") else { return };
                let on_array = field(function, "object").filter(|o| o.kind() == "array");
                let arg = field(node, "arguments").and_then(|a| children(a).first().copied());
                if let (Some(array), Some(arg)) = (on_array, arg)
                    && member(source, arg).is_some_and(|(_, p)| p == "role")
                {
                    for item in children(array) {
                        self.add_roles(source, node, item, facts);
                    }
                }
            }
            if node.kind() != "binary_expression" || !["===", "!==", "==", "!="].contains(&operator(source, node)) {
                return;
            }
            let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else { return };
            for (a, b) in [(left, right), (right, left)] {
                let Some((subject, property)) = member(source, a) else { continue };
                if property == "role" {
                    self.add_roles(source, node, b, facts);
                } else if is_user_id(source, b) && property != "id" {
                    facts.owner_signs.push(OwnerSign {
                        subject,
                        key: snake(&property),
                        name: enclosing_function(source, node),
                        at: source.at(node),
                    });
                }
            }
        });
    }
}

impl Index<'_> {
    fn add_roles(&self, source: &Source, at: Node, value: Node, facts: &mut Facts) {
        for role in self.literals(source, value) {
            facts.role_signs.push(RoleSign {
                role,
                place: enclosing_function(source, at),
                file: source.rel.clone(),
                in_policy: false,
            });
        }
    }
}

/// Keys of a `where` object, including those inside AND, OR and compound keys.
fn read_filters(source: &Source, object: Node, query: &mut RawQuery) {
    for (key, value) in pairs(source, object) {
        let nested = value.map(unwrap).filter(|v| matches!(v.kind(), "object" | "array"));
        if key == "..." {
            query.opaque = true;
        }
        // `where: { id: invoice.id }` repeats a lookup made earlier.
        if key == "id"
            && value.and_then(|v| member(source, v)).is_some_and(|(subject, p)| {
                p == "id" && !["params", "body", "input", "data", "query"].contains(&subject.as_str())
            })
        {
            query.on_loaded_record = true;
        }
        match nested {
            Some(array) if array.kind() == "array" => {
                for item in children(array) {
                    read_filters(source, item, query);
                }
            }
            Some(inner) => read_filters(source, inner, query),
            None => {
                if value.is_some_and(|v| is_user_id(source, v)) {
                    query.owner_filters.push(snake(&key));
                }
            }
        }
        query.filters.push(snake(&key));
    }
}

fn read_zod(source: &Source, call: Node, out: &mut Vec<RawBody>) {
    let mut object = None;
    walk(call, &mut |n| {
        if object.is_none()
            && n.kind() == "call_expression"
            && field(n, "function").is_some_and(|f| source.s(f) == "z.object" || source.s(f) == "z.strictObject")
        {
            object = field(n, "arguments").and_then(|a| children(a).first().copied());
        }
    });
    let Some(object) = object else { return };
    let all_optional = source.s(call).ends_with(".partial()");
    static ENUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["']([^"']+)["']"#).unwrap());
    static BOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.(min|max|gte|lte)\((\d+)").unwrap());
    for (name, value) in pairs(source, object) {
        let Some(value) = value else { continue };
        let text = source.s(value);
        let kind = match text {
            t if t.contains("number") || t.contains(".int(") || t.contains("bigint") => {
                if t.contains("int") {
                    FieldType::Int
                } else {
                    FieldType::Decimal
                }
            }
            t if t.contains("boolean") => FieldType::Bool,
            t if t.contains("date") => FieldType::Date,
            t if t.contains("uuid") => FieldType::Uuid,
            t if t.contains("string") || t.contains("enum") || t.contains("email") => FieldType::Text,
            _ => FieldType::Unknown,
        };
        let mut field = RawBody {
            name,
            kind: Some(kind),
            required: Some(
                !all_optional && ![".optional()", ".nullish()", ".default("].iter().any(|o| text.contains(o)),
            ),
            ..Default::default()
        };
        if text.contains("z.enum(") {
            field.values = ENUM.captures_iter(text).map(|c| c[1].to_string()).collect();
        }
        for bound in BOUND.captures_iter(text) {
            let n = bound[2].parse().ok();
            if matches!(&bound[1], "min" | "gte") { field.min = n } else { field.max = n }
        }
        out.push(field);
    }
}

fn prisma_op(name: &str) -> Option<Op> {
    Some(match name {
        "findFirst" | "findUnique" | "findMany" | "findFirstOrThrow" | "findUniqueOrThrow" | "count" | "aggregate"
        | "groupBy" => Op::Read,
        "create" | "createMany" | "createManyAndReturn" | "upsert" => Op::Create,
        "update" | "updateMany" | "updateManyAndReturn" => Op::Update,
        "delete" | "deleteMany" => Op::Delete,
        _ => return None,
    })
}

/// Strips `await`, parentheses, casts and `!`.
fn unwrap(node: Node) -> Node {
    match node.kind() {
        "await_expression"
        | "parenthesized_expression"
        | "as_expression"
        | "non_null_expression"
        | "satisfies_expression" => children(node).first().map(|n| unwrap(*n)).unwrap_or(node),
        _ => node,
    }
}

fn string(source: &Source, node: Node) -> Option<String> {
    let node = unwrap(node);
    (node.kind() == "string").then(|| source.s(node).trim_matches(['"', '\'']).to_string())
}

/// Properties of an object literal. Shorthand has no value. A spread is named `...`.
fn pairs<'t>(source: &Source, object: Node<'t>) -> Vec<(String, Option<Node<'t>>)> {
    if object.kind() != "object" {
        return vec![];
    }
    children(object)
        .into_iter()
        .filter_map(|n| match n.kind() {
            "pair" => Some((source.s(field(n, "key")?).trim_matches(['"', '\'']).to_string(), field(n, "value"))),
            "shorthand_property_identifier" => Some((source.s(n).to_string(), None)),
            "spread_element" => Some(("...".to_string(), None)),
            _ => None,
        })
        .collect()
}

fn member(source: &Source, node: Node) -> Option<(String, String)> {
    let node = unwrap(node);
    if node.kind() != "member_expression" {
        return None;
    }
    let object = source.s(unwrap(field(node, "object")?));
    let subject = object.rsplit('.').next().unwrap_or(object).trim_end_matches(['?', '!']);
    Some((subject.to_string(), source.s(field(node, "property")?).to_string()))
}

fn status_member(source: &Source, node: Node) -> Option<(String, String)> {
    member(source, node).filter(|(_, p)| is_status_field(p))
}

fn is_user_id(source: &Source, node: Node) -> bool {
    let text = source.s(unwrap(node)).replace(['?', '!'], "");
    let last_two: Vec<&str> = text.rsplit('.').take(2).collect();
    match last_two.as_slice() {
        ["id", owner] => ["user", "currentUser", "me", "principal", "viewer", "actor", "account"].contains(owner),
        ["userId", ..] => true,
        _ => false,
    }
}

fn parameter_names(source: &Source, function: Node) -> Vec<String> {
    if let Some(single) = field(function, "parameter") {
        return vec![source.s(single).to_string()];
    }
    let Some(list) = field(function, "parameters") else { return vec![] };
    children(list).into_iter().map(|p| field(p, "pattern").map(|n| source.s(n)).unwrap_or("").to_string()).collect()
}

fn enclosing_function(source: &Source, node: Node) -> String {
    let mut current = node.parent();
    while let Some(n) = current {
        if FUNCTION_KINDS.contains(&n.kind()) {
            if let Some(name) = field(n, "name") {
                return source.s(name).to_string();
            }
            let mut up = n.parent();
            while let Some(p) = up {
                if p.kind() == "variable_declarator" {
                    return field(p, "name").map(|x| source.s(x).to_string()).unwrap_or_default();
                }
                if p.kind() == "statement_block" {
                    break;
                }
                up = p.parent();
            }
        }
        current = n.parent();
    }
    String::new()
}

/// Whether a comparison is the condition of an `if` that does nothing but leave.
fn leads_to_refusal(node: Node) -> bool {
    let mut current = node;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "parenthesized_expression" | "binary_expression" => current = parent,
            "if_statement" => {
                let Some(then) = field(parent, "consequence") else { return false };
                let only = if then.kind() == "statement_block" {
                    let inside: Vec<Node> = children(then).into_iter().filter(|n| n.kind() != "comment").collect();
                    if inside.len() != 1 {
                        return false;
                    }
                    inside[0]
                } else {
                    then
                };
                return matches!(only.kind(), "return_statement" | "throw_statement");
            }
            _ => return false,
        }
    }
    false
}

/// Resolves a variable name to a model by naming convention.
pub fn model_for<'m>(subject: &str, models: &'m [RawModel]) -> Option<&'m RawModel> {
    models.iter().find(|m| m.name == subject).or_else(|| models.iter().find(|m| names_model(subject, &m.name)))
}

#[cfg(test)]
mod tests {
    use super::route_path;

    #[test]
    fn maps_files_to_paths() {
        assert_eq!(route_path("src/app/api/invoices/[id]/route.ts").as_deref(), Some("/api/invoices/{id}"));
        assert_eq!(route_path("app/(shop)/api/teams/[teamId]/route.ts").as_deref(), Some("/api/teams/{teamId}"));
        assert_eq!(route_path("src/lib/route.ts"), None);
    }
}
