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
const MAX_CALL_DEPTH: usize = 12;

static SIGN_IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(auth|currentUser|validateRequest|(get|require|with|load|fetch|ensure|assert|verify|check)\w*(user|auth|session|principal|login)\w*)$").unwrap()
});
static RULE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(can|may|allow|permit|is_?allowed|owns|has_?access|belongs|authorize|check_?(access|permission))")
        .unwrap()
});
static FOR_UPDATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bfor\s+(no\s+key\s+)?update\b").unwrap());
static LOCKED_TABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bfrom\s+["`\[]?(?:\w+["`\]]?\.["`\[]?)?(\w+)"#).unwrap());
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
    drop_missing_indexes(root, &mut facts);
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
    static INDEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"@@(?:unique|id)\((?:fields:\s*)?\[([^\]]+)\]").unwrap());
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
                if let Some(found) = INDEX.captures(code) {
                    model.unique.push(found[1].split(',').map(|c| snake(c.trim())).collect());
                }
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
            if rest.contains("@unique") || rest.contains("@id") {
                model.unique.push(vec![snake(column)]);
            }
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

/// The database is built from the migrations. A unique index that the schema
/// declares and no migration creates is not there.
fn drop_missing_indexes(root: &Path, facts: &mut Facts) {
    static CREATED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)CREATE\s+UNIQUE\s+INDEX\s+(?:IF\s+NOT\s+EXISTS\s+)?["`]?(\w+)["`]?\s+ON\s+(?:["`]?\w+["`]?\.)?["`]?(\w+)["`]?\s*\(([^)]*)\)\s*(WHERE)?"#).unwrap()
    });
    static ADDED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)ALTER\s+TABLE\s+(?:["`]?\w+["`]?\.)?["`]?(\w+)["`]?\s+ADD\s+(?:CONSTRAINT\s+["`]?(\w+)["`]?\s+)?UNIQUE[^(]*\(([^)]*)\)"#).unwrap()
    });
    static DROPPED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)DROP\s+(?:INDEX|CONSTRAINT)\s+(?:IF\s+EXISTS\s+)?(?:["`]?\w+["`]?\.)?["`]?(\w+)["`]?"#)
            .unwrap()
    });
    let mut files: Vec<PathBuf> = walkdir::WalkDir::new(root.join("prisma/migrations"))
        .into_iter()
        .filter_map(|e| Some(e.ok()?.into_path()))
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .collect();
    if files.is_empty() {
        return; // `prisma db push` builds the database from the schema itself.
    }
    files.sort();
    let columns =
        |list: &str| -> Vec<String> { list.split(',').map(|c| snake(c.trim().trim_matches(['"', '`']))).collect() };
    let mut there: Vec<(String, String, Vec<String>)> = vec![];
    for file in files {
        let sql = std::fs::read_to_string(file).unwrap_or_default();
        for statement in sql.split(';') {
            if let Some(made) = CREATED.captures(statement).filter(|c| c.get(4).is_none()) {
                there.push((made[1].to_string(), made[2].to_string(), columns(&made[3])));
            } else if let Some(made) = ADDED.captures(statement) {
                let name = made.get(2).map(|m| m.as_str().to_string()).unwrap_or_default();
                there.push((name, made[1].to_string(), columns(&made[3])));
            }
            for gone in DROPPED.captures_iter(statement) {
                there.retain(|(name, _, _)| *name != gone[1]);
            }
        }
    }
    for model in &mut facts.models {
        let table = &model.table;
        model.unique.retain(|index| there.iter().any(|(_, t, c)| t == table && c == index));
    }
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
    /// Table to model.
    tables: HashMap<String, String>,
}

/// Where a function runs.
#[derive(Clone, Default)]
struct Place {
    transaction: Option<usize>,
    /// The calls that led here.
    trail: Vec<Spot>,
    /// Variables that hold a value of the signed-in user's, such as their team.
    mine: HashSet<String>,
    /// Variables that hold the request's idempotency key.
    keys: HashSet<String>,
    /// The function is only called under some condition, other than a role.
    sometimes: bool,
    /// The innermost parts of the callers that may be skipped, such as the body
    /// of an `if`. These count roles too: final states bind everyone.
    within: Vec<Part>,
    /// The `try` bodies of the callers that swallow what is thrown.
    caught: Vec<Part>,
    /// A caller may have answered with a record before it got here.
    answered: bool,
    /// Which record each variable holds, or belongs to.
    rows: HashMap<String, String>,
    /// Variables that hold a record read from the database, and what keeps it still.
    loaded: HashMap<String, Hold>,
    /// Where the function starts.
    start: usize,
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
            tables: models.iter().map(|m| (m.table.to_lowercase(), m.name.clone())).collect(),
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
                let mut visited = Visited::default();
                self.read_function(
                    Function { source, node: function },
                    HashSet::new(),
                    Place::default(),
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
        bodies: HashSet<String>,
        place: Place,
        visited: &mut Visited,
        route: &mut RawRoute,
        facts: &mut Facts,
    ) {
        let place = Place { start: function.node.start_byte(), ..place };
        let mut read = |visited: &mut Visited, route: &mut RawRoute| {
            self.read_nodes(function, bodies.clone(), place.clone(), visited, route, facts);
        };
        visited.read(function.node.id(), "", route, &mut read);
    }

    fn read_nodes(
        &self,
        function: Function<'a>,
        mut bodies: HashSet<String>,
        mut place: Place,
        visited: &mut Visited,
        route: &mut RawRoute,
        facts: &mut Facts,
    ) {
        let source = function.source;
        let params = parameter_names(source, function.node);
        let Some(body) = field(function.node, "body") else { return };

        let mut nodes = Vec::new();
        walk(body, &mut |n| nodes.push(n));
        let mut loaded = std::mem::take(&mut place.loaded);
        for node in nodes {
            match node.kind() {
                "variable_declarator" => {
                    let (Some(name), Some(value)) = (field(node, "name"), field(node, "value")) else { continue };
                    let names_in = |n: Node<'a>| if n.kind() == "identifier" { vec![n] } else { children(n) };
                    let called = field(unwrap(value), "function").map(|f| source.s(f)).unwrap_or("");
                    let from_me = name.kind() == "object_pattern"
                        && (SIGN_IN.is_match(called) || is_user(source, unwrap(value), &bodies));
                    let (mine, key) = (
                        from_me || is_mine(source, value, &place.mine, &bodies),
                        is_request_key(source.s(value), &place.keys),
                    );
                    for n in names_in(name) {
                        let text = source.s(n).to_string();
                        if mine {
                            place.mine.insert(text.clone())
                        } else {
                            place.mine.remove(&text)
                        };
                        if key {
                            place.keys.insert(text)
                        } else {
                            place.keys.remove(&text)
                        };
                    }
                    let hold = self.read_under(source, value, &place, route);
                    for n in names_in(name) {
                        let text = source.s(n).to_string();
                        let plain = matches!(name.kind(), "identifier" | "array_pattern");
                        let row = self.row(source, value, &place).filter(|_| plain);
                        let row = row.unwrap_or_else(|| format!("{text}@{}:{}", source.rel, node.start_byte()));
                        place.rows.insert(text.clone(), row);
                        match hold {
                            Some(hold) => loaded.insert(text, hold),
                            None => loaded.remove(&text),
                        };
                    }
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
                // let order; ... order = await db.order.findFirst(...)
                "assignment_expression" => {
                    let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else { continue };
                    if left.kind() == "identifier" {
                        let text = source.s(left).to_string();
                        let row = self.row(source, right, &place);
                        let row = row.unwrap_or_else(|| format!("{text}@{}:{}", source.rel, node.start_byte()));
                        place.rows.insert(text.clone(), row);
                        match self.read_under(source, right, &place, route) {
                            Some(hold) => loaded.insert(text, hold),
                            None => loaded.remove(&text),
                        };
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
                "binary_expression" => self.read_comparison(source, node, &loaded, &place, route),
                "call_expression" => {
                    self.read_call(source, node, &bodies, &loaded, &place, visited, route, facts);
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
        loaded: &HashMap<String, Hold>,
        place: &Place,
        visited: &mut Visited,
        route: &mut RawRoute,
        facts: &mut Facts,
    ) {
        let Some(function) = field(node, "function") else { return };
        let args = field(node, "arguments").map(children).unwrap_or_default();
        let always = !place.sometimes && enclosing_branch(source, node, &is_about_role).is_none();
        let inside = || {
            let mut trail = place.trail.clone();
            trail.push((source.rel.clone(), node.start_byte()));
            let transaction = transaction(source, node).map(|t| t.0).or(place.transaction);
            let part = |n: Node| (source.rel.clone(), n.byte_range());
            let within = place.within.iter().cloned().chain(branch(source, node)).collect();
            let caught = place.caught.iter().cloned().chain(caught_in(node).into_iter().map(part)).collect();
            let answered = place.answered || has_answered(source, node);
            let loaded = loaded.clone();
            Place { transaction, trail, sometimes: !always, within, caught, answered, loaded, ..place.clone() }
        };
        // A rule from a package, or one that is built elsewhere.
        let called = source.s(function).rsplit('.').next().unwrap_or("");
        let is_rule = RULE.is_match(called) && !SIGN_IN.is_match(called) && !args.is_empty();
        if is_rule && !self.functions.contains_key(called) && refused_when(source, node).is_some() {
            route.unread_guard.get_or_insert(format!("`{called}` ({})", source.at(node)));
        }

        if function.kind() == "member_expression" {
            let property = field(function, "property").map(|p| source.s(p)).unwrap_or("");
            let Some(object) = field(function, "object").map(unwrap) else { return };
            if let Some(op) = prisma_op(property)
                && let Some(model) = self.prisma_model(source, object)
            {
                self.read_query(source, node, model, op, property, args.first().copied(), bodies, inside(), route);
                return;
            }
            if ["$queryRaw", "$executeRaw", "$queryRawUnsafe", "$executeRawUnsafe"].contains(&property) {
                let text = field(node, "arguments").map(|a| source.s(a)).unwrap_or("");
                match LOCKED_TABLE.captures(text).filter(|_| FOR_UPDATE.is_match(text)) {
                    Some(table) => match self.tables.get(&table[1].to_lowercase()) {
                        Some(model) => route.locks.push((model.clone(), inside().transaction)),
                        None => route.may_lock = true,
                    },
                    None => route.may_lock |= property.starts_with("$execute") || FOR_UPDATE.is_match(text),
                }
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
                    let states: Vec<String> =
                        children(object).into_iter().flat_map(|c| self.literals(source, c)).collect();
                    for state in &states {
                        route.status_accepts.push(RawStatus { subject: subject.clone(), state: state.clone() });
                    }
                    if let Some(on) = args.first() {
                        self.note_check(source, (node, *on), true, subject, states, loaded, place, route);
                    }
                }
                return;
            }
            self.follow(source, property, &args, bodies, inside(), visited, route, facts, true);
        } else if function.kind() == "identifier" {
            let name = source.s(function);
            route.add_call(name);
            // It counts for a proof if nothing was shown or changed before it, and nothing swallows it.
            let changes = |q: &RawQuery| matches!(q.op, Op::Update | Op::Delete);
            let first = !place.answered && !has_answered(source, node) && !route.queries.iter().any(changes);
            let heard = place.caught.is_empty() && caught_in(node).is_empty();
            if always && first && heard {
                route.sure_calls.push(name.into());
                let here = place.trail.is_empty() || leaves_by_throwing(node);
                if here && refused_when(source, node) == Some(false) && settles(source, node, false, &is_about_role) {
                    route.gates.push((name.into(), None));
                }
            }
            if SIGN_IN.is_match(name) {
                route.signed_in = true;
                return;
            }
            self.follow(source, name, &args, bodies, inside(), visited, route, facts, false);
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
        place: Place,
        visited: &mut Visited,
        route: &mut RawRoute,
        facts: &mut Facts,
        is_method: bool,
    ) {
        let mut place = place;
        if METHODS.contains(&name) {
            return;
        }
        let Some(candidates) = self.functions.get(name) else { return };
        if place.trail.len() > MAX_CALL_DEPTH {
            route.status_unclear = true; // whatever it writes goes unread
            return;
        }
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
        let mut given = vec![];
        let (mut rows, mut loaded) = (HashMap::new(), HashMap::new());
        for (param, arg) in parameter_names(target.source, target.node).iter().zip(args) {
            if bodies.contains(source.s(unwrap(*arg))) {
                inner.insert(param.clone());
            }
            given.push((
                param.clone(),
                is_mine(source, *arg, &place.mine, bodies),
                is_request_key(source.s(*arg), &place.keys),
            ));
            let new = || format!("new@{}:{}", source.rel, arg.start_byte());
            rows.insert(param.clone(), self.row(source, *arg, &place).unwrap_or_else(new));
            if let Some(hold) = place.loaded.get(source.s(unwrap(*arg))) {
                loaded.insert(param.clone(), *hold);
            }
        }
        (place.rows, place.loaded) = (rows, loaded);
        place.mine = given.iter().filter(|(_, mine, _)| *mine).map(|(p, ..)| p.clone()).collect();
        place.keys = given.into_iter().filter(|(_, _, key)| *key).map(|(p, ..)| p).collect();
        self.read_function(*target, inner, place, visited, route, facts);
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
        place: Place,
        route: &mut RawRoute,
    ) {
        let (mut asks, mut writes) = (None, false);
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
            mine: vec![],
            unscoped: false,
            row: None,
        };
        let row = self.row(source, node, &place);
        for (key, value) in arg.map(|a| pairs(source, a)).unwrap_or_default() {
            match key.as_str() {
                "where" => match value.map(unwrap) {
                    Some(v) if v.kind() == "object" => {
                        read_filters(source, v, &mut query, &|v| is_mine(source, v, &place.mine, bodies), true);
                        for (k, v) in pairs(source, v) {
                            if let (true, Some(v)) = (is_status_field(&k), v) {
                                let states = self.asked_states(source, v);
                                for state in &states {
                                    let state = state.clone();
                                    route.status_accepts.push(RawStatus { subject: model.clone(), state });
                                }
                                asks = Some(states);
                            }
                        }
                    }
                    _ => query.opaque = true,
                },
                "data" | "create" | "update" => {
                    let Some(value) = value.map(unwrap) else { continue };
                    // The whole request goes into the record, and it may hold a status.
                    let takes = |b: &RawBody| is_status_field(&b.name);
                    let whole = value.kind() != "object" || pairs(source, value).iter().any(|(k, _)| k == "...");
                    if op == Op::Update && whole && (route.body.is_empty() || route.body.iter().any(takes)) {
                        writes = true;
                        route.status_unclear = true;
                    }
                    for (k, v) in pairs(source, value) {
                        if snake(&k).contains("idempoten") && key != "update" {
                            let text = v.map(|v| source.s(v)).unwrap_or(&k);
                            route.key_values.push(is_request_key(text, &place.keys));
                        }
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
                            route.status_unclear |= !from_body && op != Op::Create;
                        }
                        writes |= op != Op::Create;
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
        // A version column does the work of a lock.
        let versioned = |f: &String| f.contains("version") || f == "updated_at";
        route.may_lock |= op == Op::Update && query.filters.iter().any(versioned);
        let at = source.at(node);
        let transaction = place.transaction;
        if writes {
            let asks = asks.as_ref().is_some_and(|s| !s.is_empty());
            route.state_writes.push(StateWrite {
                subject: model.clone(),
                asks,
                transaction,
                row: row.clone(),
                query: node.id(),
                trail: place.trail.clone(),
            });
        }
        if let Some(states) = asks {
            let hold = match transaction.filter(|t| route.locks.contains(&(model.clone(), Some(*t)))) {
                _ if states.is_empty() => Hold::Unclear,
                _ if op == Op::Update => Hold::InWrite,
                Some(transaction) => Hold::Locked(transaction),
                None => Hold::Free,
            };
            route.state_checks.push(StateCheck {
                subject: model,
                states,
                refuses: false,
                hold,
                covers: place.within.clone(),
                refused: None,
                row,
                query: node.id(),
                trail: place.trail,
                beside: None,
                at,
            });
        }
        route.queries.push(query);
    }

    /// `"OPEN"`, `Status.OPEN` or `{ in: ["OPEN", "DRAFT"] }`. Nothing for any other condition.
    fn asked_states(&self, source: &Source, value: Node) -> Vec<String> {
        let value = unwrap(value);
        match pairs(source, value).as_slice() {
            [] => self.literals(source, value),
            [(key, Some(list))] if key == "in" => {
                children(unwrap(*list)).into_iter().flat_map(|n| self.literals(source, n)).collect()
            }
            [(key, Some(one))] if key == "equals" => self.literals(source, *one),
            _ => vec![],
        }
    }

    /// A name for the record an expression holds, or for the value it is. The
    /// same name means the same row.
    fn row(&self, source: &Source, node: Node, place: &Place) -> Option<String> {
        let node = unwrap(node);
        let of_id = |row: String| row.strip_suffix("->id").map(str::to_string).unwrap_or(row);
        match node.kind() {
            "identifier" | "shorthand_property_identifier" => {
                let name = source.s(node);
                Some(place.rows.get(name).cloned().unwrap_or_else(|| format!("{name}@{}:{}", source.rel, place.start)))
            }
            "member_expression" => {
                let property = source.s(field(node, "property")?);
                Some(format!("{}->{property}", self.row(source, field(node, "object")?, place)?))
            }
            "string" => string(source, node),
            "call_expression" => {
                let function = field(node, "function").filter(|f| f.kind() == "member_expression")?;
                let name = source.s(field(function, "property")?);
                let found = || format!("found@{}:{}", source.rel, node.start_byte());
                if name.starts_with("$queryRaw") {
                    // SELECT ... WHERE id = ${id} FOR UPDATE
                    let mut id = None;
                    walk(node, &mut |n| {
                        if n.kind() == "template_substitution" {
                            let before = source.text[node.start_byte()..n.start_byte()].trim_end();
                            let column = before.strip_suffix('=').map(|b| b.trim_end().trim_end_matches('"'));
                            if column.is_some_and(|c| c.ends_with("\"id") || c.ends_with(" id") || c.ends_with(".id")) {
                                id = children(n).first().copied();
                            }
                        }
                    });
                    return Some(id.and_then(|n| self.row(source, n, place)).map_or_else(found, of_id));
                }
                let op = prisma_op(name)?;
                let filter = children(field(node, "arguments")?)
                    .first()
                    .and_then(|a| pairs(source, *a).into_iter().find(|(k, _)| k == "where").and_then(|(_, v)| v));
                let id = filter.and_then(|w| self.id_asked(source, unwrap(w), place)).map(of_id);
                if name.ends_with("Many") || op == Op::Create { id } else { Some(id.unwrap_or_else(found)) }
            }
            _ => None,
        }
    }

    /// The value that a `where` asks the id to have.
    fn id_asked(&self, source: &Source, filter: Node, place: &Place) -> Option<String> {
        if filter.kind() != "object" {
            return None;
        }
        children(filter).into_iter().find_map(|n| {
            if n.kind() == "shorthand_property_identifier" {
                return self.row(source, n, place).filter(|_| source.s(n) == "id");
            }
            let (key, value) = (field(n, "key")?, unwrap(field(n, "value")?));
            match source.s(key) {
                "id" => self.row(source, value, place),
                "AND" if value.kind() == "array" => {
                    children(value).into_iter().find_map(|part| self.id_asked(source, unwrap(part), place))
                }
                _ => None,
            }
        })
    }

    /// For a variable set from a database read: whether the row stays as it was read.
    fn read_under(&self, source: &Source, value: Node, place: &Place, route: &RawRoute) -> Option<Hold> {
        let call = unwrap(value);
        let function = field(call, "function").filter(|f| f.kind() == "member_expression")?;
        let property = source.s(field(function, "property")?);
        let here = transaction(source, call);
        let id = here.map(|t| t.0).or(place.transaction);
        if property.starts_with("$queryRaw") {
            let locks = FOR_UPDATE.is_match(source.s(call));
            return Some(id.filter(|_| locks).map_or(Hold::Unclear, Hold::Locked));
        }
        prisma_op(property).filter(|op| *op == Op::Read)?;
        let model = self.prisma_model(source, unwrap(field(function, "object")?))?;
        let locked = id.filter(|t| here.is_some_and(|h| h.1) || route.locks.contains(&(model, Some(*t))));
        Some(locked.map_or(Hold::Free, Hold::Locked))
    }

    #[allow(clippy::too_many_arguments)]
    fn note_check(
        &self,
        source: &Source,
        (node, status): (Node, Node),
        equal: bool,
        subject: String,
        states: Vec<String>,
        loaded: &HashMap<String, Hold>,
        place: &Place,
        route: &mut RawRoute,
    ) {
        let part = |n: Node| (source.rel.clone(), n.byte_range());
        let mut trail = place.trail.clone();
        trail.push((source.rel.clone(), node.start_byte()));
        let mut check = StateCheck {
            // A record that came from elsewhere, such as an argument.
            hold: loaded.get(&subject).copied().unwrap_or(Hold::Free),
            subject,
            refuses: false,
            covers: place.within.iter().cloned().chain(branch(source, node)).collect(),
            refused: None,
            row: field(unwrap(status), "object").and_then(|o| self.row(source, o, place)),
            query: node.id(),
            trail,
            beside: None,
            at: source.at(node),
            states,
        };
        // Turned away when the comparison is true, or when it is false.
        let refused_when = refused_when(source, node);
        match refused_when {
            Some(when) if settles(source, node, when, &is_about_status) => {
                check.refuses = equal == when;
                if leaves_by_throwing(node) {
                    check.covers.extend(caught_in(node).into_iter().map(part).chain(place.caught.iter().cloned()));
                } else {
                    check.covers.extend(function_around(node).map(part));
                }
                check.refused = block_when_refused(node).map(part);
            }
            None if equal && settles(source, node, false, &is_about_status) => match body_it_guards(source, node) {
                Some(body) => check.covers.push(part(body)),
                None => check.hold = Hold::Unclear,
            },
            _ => check.hold = Hold::Unclear,
        }
        if check.states.is_empty() {
            check.hold = Hold::Unclear;
        }
        route.state_checks.push(check);
    }

    fn read_comparison(
        &self,
        source: &Source,
        node: Node,
        loaded: &HashMap<String, Hold>,
        place: &Place,
        route: &mut RawRoute,
    ) {
        let op = operator(source, node);
        if !["===", "!==", "==", "!="].contains(&op) {
            return;
        }
        let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else { return };
        for (a, b) in [(left, right), (right, left)] {
            let Some((subject, _)) = status_member(source, a) else { continue };
            let states = self.literals(source, b);
            self.note_check(source, (node, a), op.starts_with('='), subject.clone(), states, loaded, place, route);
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
                } else if property != "id" {
                    let by_owner = is_user_id(source, b);
                    let theirs = is_mine(source, b, &HashSet::new(), &HashSet::new());
                    if !by_owner && !theirs {
                        continue;
                    }
                    let plain_id = source.s(unwrap(b)) == "userId" && from_session(source, b, "userId");
                    let sign = OwnerSign {
                        subject,
                        key: snake(&property),
                        name: enclosing_function(source, node),
                        at: source.at(node),
                        // A name can lie. A proof needs to see where the user comes from.
                        firm: (theirs || plain_id)
                            && is_firm(source, node)
                            && enclosing_branch(source, node, &is_about_role).is_none()
                            && caught_in(node).is_empty()
                            && !has_answered(source, node),
                        effect: effect(source, node),
                        row: None,
                    };
                    if by_owner { &mut facts.owner_signs } else { &mut facts.tenant_signs }.push(sign);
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

/// Names that stand for the signed-in user.
const USERS: [&str; 9] = ["user", "currentUser", "me", "principal", "viewer", "actor", "account", "session", "auth"];

/// Whether an expression is the signed-in user or their session.
fn is_user(source: &Source, node: Node, bodies: &HashSet<String>) -> bool {
    let text = source.s(node).replace(['?', '!'], "");
    let root = text.split('.').next().unwrap_or("");
    let sent = bodies.contains(root) || ["req", "request", "body", "input", "params", "data"].contains(&root);
    !sent && text.rsplit('.').next().is_some_and(|last| USERS.contains(&last)) && from_session(source, node, root)
}

/// Whether a variable holds what signing in gave. A parameter does: what it is
/// called is all there is to go by. A variable does if its value says so.
fn from_session(source: &Source, node: Node, name: &str) -> bool {
    let mut function = node.parent();
    while let Some(f) = function {
        if FUNCTION_KINDS.contains(&f.kind()) {
            let mut value = None;
            walk(f, &mut |n| {
                if n.kind() == "variable_declarator" && field(n, "name").is_some_and(|x| declares(source, x, name)) {
                    value = field(n, "value");
                }
            });
            if let Some(value) = value {
                let text = source.s(value).to_lowercase();
                let signs = ["auth", "session", "cookie", "token", "currentuser", "getuser", "requireuser"];
                return signs.iter().any(|w| text.contains(w));
            }
        }
        function = f.parent();
    }
    true
}

/// Whether a pattern such as `{ user, team }` declares a name.
fn declares(source: &Source, pattern: Node, name: &str) -> bool {
    let mut found = false;
    walk(pattern, &mut |n| found |= children(n).is_empty() && source.s(n) == name);
    found
}

fn effect(source: &Source, node: Node) -> Effect {
    if refused_when(source, node).is_none() {
        return Effect::Answers;
    }
    let mut current = Some(node);
    while let Some(n) = current.filter(|n| n.kind() != "if_statement") {
        current = n.parent();
    }
    match current.and_then(|i| first(field(i, "consequence")?, &["throw_statement"])) {
        Some(_) => Effect::Throws,
        None => Effect::Returns,
    }
}

/// Whether an expression is a value of the signed-in user's, such as
/// `session.user.practiceId`, or a variable that was set to one.
fn is_mine(source: &Source, node: Node, mine: &HashSet<String>, bodies: &HashSet<String>) -> bool {
    let node = unwrap(node);
    match node.kind() {
        "identifier" | "shorthand_property_identifier" => mine.contains(source.s(node)),
        "member_expression" => field(node, "object").is_some_and(|o| is_user(source, unwrap(o), bodies)),
        _ => false,
    }
}

/// Whether only the owner gets past this comparison, except by role.
fn is_firm(source: &Source, node: Node) -> bool {
    let equal = operator(source, node).starts_with('=');
    if let Some(when) = refused_when(source, node) {
        return when != equal && settles(source, node, when, &is_about_role);
    }
    // `return user.role === "admin" || project.ownerId === user.id`
    if !equal || !settles(source, node, false, &is_about_role) {
        return false;
    }
    let mut current = node;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "parenthesized_expression" => {}
            "binary_expression" if ["&&", "||"].contains(&operator(source, parent)) => {}
            "arrow_function" => return true,
            "return_statement" => {
                // Every other way to a yes has to be about the role.
                let mut function = parent.parent();
                while let Some(f) = function.filter(|f| !FUNCTION_KINDS.contains(&f.kind())) {
                    function = f.parent();
                }
                let mut others = true;
                if let Some(f) = function {
                    walk(f, &mut |n| {
                        if n.kind() == "return_statement" && n != parent {
                            let text = source.s(n).trim_start_matches("return").trim_matches([' ', ';']);
                            others &= ["false", "null", ""].contains(&text) || is_about_role(text);
                        }
                    });
                }
                return others;
            }
            _ => return false,
        }
        current = parent;
    }
    false
}

/// Keys of a `where` object, including those inside AND, OR and compound keys.
/// `binds`: a row has to meet this part, whatever else it meets.
fn read_filters(source: &Source, object: Node, query: &mut RawQuery, is_mine: &dyn Fn(Node) -> bool, binds: bool) {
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
                    read_filters(source, item, query, is_mine, binds && key == "AND");
                }
            }
            Some(inner) => {
                let binds = binds && !["OR", "NOT", "not", "none", "every", "isNot"].contains(&key.as_str());
                if binds && pairs(source, inner).iter().any(|(k, v)| k == "equals" && v.is_some_and(is_mine)) {
                    query.mine.push(snake(&key));
                }
                read_filters(source, inner, query, is_mine, binds)
            }
            None => {
                // `{ practiceId }` is short for `{ practiceId: practiceId }`.
                let own = value.or_else(|| {
                    children(object).into_iter().find(|n| n.kind().starts_with("shorthand") && source.s(*n) == key)
                });
                if binds && own.is_some_and(is_mine) {
                    query.mine.push(snake(&key));
                }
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

/// Like `refusal` for PHP: whether the request is turned away when the
/// expression is true, or when it is false. Nothing if it is not turned away.
fn refused_when(source: &Source, node: Node) -> Option<bool> {
    let mut when = true;
    let mut current = node;
    loop {
        let parent = current.parent()?;
        match parent.kind() {
            "parenthesized_expression" => {}
            "binary_expression" if ["&&", "||"].contains(&operator(source, parent)) => {}
            "unary_expression" if operator(source, parent) == "!" => when = !when,
            "if_statement" => {
                let asked = field(parent, "condition") == Some(current);
                let then = field(parent, "consequence")?;
                let inside = if then.kind() == "statement_block" { children(then) } else { vec![then] };
                let leaves = inside.last().is_some_and(|n| matches!(n.kind(), "return_statement" | "throw_statement"));
                let acts = [".update", ".create", ".delete", ".upsert"].iter().any(|w| source.s(then).contains(w));
                return (asked && leaves && !acts).then_some(when);
            }
            _ => return None,
        }
        current = parent;
    }
}

/// The part of its function that may be skipped and that a node is in.
fn branch(source: &Source, node: Node) -> Option<Part> {
    enclosing_branch(source, node, &|_| false).map(|b| (source.rel.clone(), b.byte_range()))
}

/// The body of the `if` whose condition a node is part of.
fn block_when_refused(node: Node) -> Option<Node> {
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind() == "if_statement" {
            return field(parent, "consequence");
        }
        current = parent;
    }
    None
}

fn leaves_by_throwing(node: Node) -> bool {
    block_when_refused(node).is_some_and(|b| {
        let last = if b.kind() == "statement_block" { children(b).last().copied() } else { Some(b) };
        last.is_some_and(|n| n.kind() == "throw_statement")
    })
}

/// Whether an earlier `return` of the same function may have answered with a
/// record: with a variable that was read from somewhere.
fn has_answered(source: &Source, node: Node) -> bool {
    let Some(function) = function_around(node) else { return false };
    let mut read: HashSet<String> = HashSet::new();
    let mut answered = false;
    walk(function, &mut |n| {
        if n.end_byte() > node.start_byte() {
            return;
        }
        if n.kind() == "variable_declarator"
            && let (Some(name), Some(value)) = (field(n, "name"), field(n, "value"))
            && source.s(value).contains("await")
            && name.kind() == "identifier"
        {
            read.insert(source.s(name).to_string());
        }
        let skipped = || enclosing_branch(source, n, &is_about_role).is_some();
        if n.kind() == "return_statement" && function_around(n) == Some(function) && skipped() {
            walk(n, &mut |v| answered |= v.kind() == "identifier" && read.contains(source.s(v)));
        }
    });
    answered
}

/// The `$transaction` call a node runs in, and whether it is serializable.
fn transaction(source: &Source, node: Node) -> Option<(usize, bool)> {
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind() == "call_expression"
            && field(parent, "arguments") == Some(current)
            && field(parent, "function").is_some_and(|f| source.s(f).ends_with(".$transaction"))
        {
            return Some((parent.id(), source.s(parent).contains("Serializable")));
        }
        current = parent;
    }
    None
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
