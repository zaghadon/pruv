//! The application's classes, found by full name. A short name is resolved the
//! way PHP does it, through the file's imports and namespace, because two
//! classes may share one.

use super::php::*;
use crate::scan::facts::RawModel;
use crate::scan::names::{names_model, snake};
use crate::scan::syntax::*;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

const CLASS_KINDS: [&str; 4] = ["class_declaration", "enum_declaration", "trait_declaration", "interface_declaration"];
/// Methods that define a relation: name, leads to many records, those records belong to this one.
const RELATIONS: [(&str, bool, bool); 10] = [
    ("hasMany", true, true),
    ("hasOne", false, true),
    ("hasManyThrough", true, true),
    ("hasOneThrough", false, true),
    ("morphMany", true, true),
    ("morphOne", false, true),
    ("belongsTo", false, false),
    ("belongsToMany", true, false),
    ("morphToMany", true, false),
    ("morphedByMany", true, false),
];

pub struct Relation {
    pub model: String,
    pub many: bool,
    pub owned: bool,
}

#[derive(Clone, Copy)]
pub struct Method<'a> {
    pub source: &'a Source,
    pub node: Node<'a>,
}

pub struct Class<'a> {
    pub name: String,
    pub source: &'a Source,
    pub node: Node<'a>,
    pub is_enum: bool,
    pub methods: HashMap<String, Method<'a>>,
    /// Constants and enum cases with a string value, in source order.
    pub constants: Vec<(String, String)>,
    /// As written after `extends`.
    pub parent: Option<String>,
    traits: Vec<String>,
}

#[derive(Default)]
struct Names {
    namespace: String,
    imports: HashMap<String, String>,
}

/// What a variable or expression holds, as far as the scan can tell.
#[derive(Clone, Debug, PartialEq)]
pub enum Held {
    /// The signed-in user.
    Me,
    /// One record of this model.
    Model(String),
    /// An object of this application class.
    Object(String),
    /// One of these fixed values.
    Values(Vec<String>),
}

pub type Scope = HashMap<String, Held>;

pub struct Index<'a> {
    pub classes: HashMap<String, Class<'a>>,
    by_name: HashMap<String, Vec<String>>,
    names: HashMap<&'a str, Names>,
    pub models: Vec<RawModel>,
    /// The name of the model that signs in.
    pub principal: Option<String>,
    /// Model name to the enum its status is cast to.
    pub status_enums: HashMap<String, String>,
}

impl<'a> Index<'a> {
    pub fn build(sources: &'a [Source]) -> Index<'a> {
        let mut index = Index {
            classes: HashMap::new(),
            by_name: HashMap::new(),
            names: HashMap::new(),
            models: vec![],
            principal: None,
            status_enums: HashMap::new(),
        };
        for source in sources {
            let names = read_names(source);
            walk(source.tree.root_node(), &mut |node| {
                if CLASS_KINDS.contains(&node.kind())
                    && let Some(class) = read_class(source, node)
                {
                    let full = qualify(&names.namespace, &class.name);
                    index.by_name.entry(class.name.clone()).or_default().push(full.clone());
                    index.classes.insert(full, class);
                }
            });
            index.names.insert(&source.rel, names);
        }
        index
    }

    /// The full name of a class of this application, from how `source` writes it.
    pub fn resolve(&self, source: &Source, written: &str) -> Option<String> {
        let written = written.trim_start_matches('?');
        if written.contains('|') {
            let mut parts = written.split('|').map(str::trim).filter(|p| *p != "null");
            return match (parts.next(), parts.next()) {
                (Some(only), None) => self.resolve(source, only),
                _ => None,
            };
        }
        if let Some(full) = written.strip_prefix('\\') {
            return self.classes.contains_key(full).then(|| full.to_string());
        }
        let names = self.names.get(source.rel.as_str())?;
        let (head, rest) = written.split_once('\\').map(|(h, r)| (h, Some(r))).unwrap_or((written, None));
        if let Some(import) = names.imports.get(head) {
            let full = rest.map(|r| format!("{import}\\{r}")).unwrap_or(import.clone());
            return self.classes.contains_key(&full).then_some(full);
        }
        let full = qualify(&names.namespace, written);
        self.classes.contains_key(&full).then_some(full)
    }

    /// Like `resolve`, but also knows `self`, `static` and `parent`.
    pub fn resolve_in(&self, source: &Source, written: &str, this: &str, node: Node) -> Option<String> {
        match written {
            "static" | "$this" => Some(this.to_string()),
            "self" => self.enclosing(source, node).or(Some(this.to_string())),
            "parent" => {
                let class = self.classes.get(&self.enclosing(source, node)?)?;
                self.resolve(class.source, class.parent.as_ref()?)
            }
            _ => self.resolve(source, written),
        }
    }

    /// The only class with this short name.
    pub fn by_short_name(&self, name: &str) -> Option<&String> {
        match self.by_name.get(name)?.as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    pub fn enclosing(&self, source: &Source, node: Node) -> Option<String> {
        let mut current = Some(node);
        while let Some(n) = current {
            if CLASS_KINDS.contains(&n.kind()) {
                return Some(qualify(&self.names.get(source.rel.as_str())?.namespace, source.s(field(n, "name")?)));
            }
            current = n.parent();
        }
        None
    }

    /// Finds a method on a class, its traits or its parents.
    pub fn method(&self, class: &str, name: &str) -> Option<Method<'a>> {
        self.method_within(class, name, 0)
    }

    fn method_within(&self, class: &str, name: &str, depth: usize) -> Option<Method<'a>> {
        let class = self.classes.get(class).filter(|_| depth < 8)?;
        class.methods.get(name).copied().or_else(|| {
            let above = class.traits.iter().chain(&class.parent);
            above.filter_map(|t| self.resolve(class.source, t)).find_map(|t| self.method_within(&t, name, depth + 1))
        })
    }

    /// A class, its traits and its parents, as far as they are in this application.
    /// Also the traits that are not.
    pub fn parts(&self, class: &str) -> (Vec<(&'a Source, Node<'a>)>, Vec<String>) {
        let (mut parts, mut elsewhere) = (vec![], vec![]);
        let mut open = vec![class.to_string()];
        let mut seen = HashSet::new();
        while let Some(name) = open.pop().filter(|_| seen.len() < 32) {
            let Some(class) = self.classes.get(&name).filter(|_| seen.insert(name.clone())) else { continue };
            parts.push((class.source, class.node));
            open.extend(class.parent.iter().filter_map(|p| self.resolve(class.source, p)));
            for written in &class.traits {
                match self.resolve(class.source, written) {
                    Some(full) => open.push(full),
                    None => elsewhere.push(last_part(written).to_string()),
                }
            }
        }
        (parts, elsewhere)
    }

    /// Whether a class extends something with this short name, however far up.
    pub fn extends(&self, class: &str, ancestor: &str) -> bool {
        let mut current = self.classes.get(class);
        for _ in 0..8 {
            let Some((c, parent)) = current.and_then(|c| Some((c, c.parent.as_ref()?))) else { return false };
            if last_part(parent) == ancestor {
                return true;
            }
            current = self.resolve(c.source, parent).and_then(|p| self.classes.get(&p));
        }
        false
    }

    // -------------------------------------------------------------- models

    pub fn model_named(&self, name: &str) -> Option<&RawModel> {
        self.models.iter().find(|m| m.name == name)
    }

    pub fn model_of_class(&self, class: &str) -> Option<&RawModel> {
        self.models.iter().find(|m| m.class.as_deref() == Some(class))
    }

    pub fn class_of_model(&self, model: &str) -> Option<&str> {
        self.model_named(model)?.class.as_deref()
    }

    /// The model a name such as `invoices` or `$invoice` stands for by convention.
    pub fn model_like(&self, name: &str) -> Option<&RawModel> {
        self.model_named(name).or_else(|| self.models.iter().find(|m| names_model(name, &m.name)))
    }

    /// Where `$user->holds` leads.
    pub fn relation(&self, model: &str, name: &str) -> Option<Relation> {
        let Some(method) = self.class_of_model(model).and_then(|c| self.method(c, name)) else {
            let found = self.model_like(name)?;
            let many = found.name.to_lowercase() != name.replace('_', "").to_lowercase();
            return Some(Relation { model: found.name.clone(), many, owned: many });
        };
        let mut found = None;
        walk(method.node, &mut |n| {
            if found.is_some() || !is_member_call(n) {
                return;
            }
            let Some((_, many, owned)) =
                field(n, "name").and_then(|x| RELATIONS.iter().find(|(r, ..)| *r == method.source.s(x)))
            else {
                return;
            };
            let target = arguments(n).first().and_then(|a| self.resolve(method.source, class_text(method.source, *a)?));
            found = target.and_then(|t| self.model_of_class(&t)).map(|m| Relation {
                model: m.name.clone(),
                many: *many,
                owned: *owned,
            });
        });
        found
    }

    /// A value of a declared type: a record, or an object whose methods can be followed.
    pub fn typed(&self, source: &Source, written: &str) -> Option<Held> {
        let class = self.resolve(source, written)?;
        if let Some(model) = self.model_of_class(&class) {
            return Some(Held::Model(model.name.clone()));
        }
        (!self.classes[&class].is_enum).then_some(Held::Object(class))
    }

    /// What `$this->name` holds, from a typed property or a constructor parameter.
    pub fn property_type(&self, class: &str, name: &str) -> Option<Held> {
        let mut current = Some(class.to_string());
        let mut seen = HashSet::new();
        while let Some(at) = current.filter(|c| seen.insert(c.clone())) {
            let class = self.classes.get(&at)?;
            if let Some(constructor) = class.methods.get("__construct")
                && let Some(p) = parameters(class.source, constructor.node).into_iter().find(|p| p.name == name)
            {
                return self.typed(class.source, &p.kind);
            }
            let mut written = None;
            walk(class.node, &mut |n| {
                let names_it = |c: &Node| {
                    c.kind() == "property_element"
                        && field(*c, "name").is_some_and(|x| class.source.s(x).trim_start_matches('$') == name)
                };
                if n.kind() == "property_declaration" && children(n).iter().any(names_it) {
                    written = field(n, "type").map(|t| class.source.s(t));
                }
            });
            if let Some(written) = written {
                return self.typed(class.source, written);
            }
            current = class.parent.as_ref().and_then(|p| self.resolve(class.source, p));
        }
        None
    }

    // -------------------------------------------------------------- values

    /// The fixed strings an expression can stand for.
    pub fn literals(&self, source: &Source, node: Node) -> Vec<String> {
        match node.kind() {
            "string" | "encapsed_string" => string(source, node).into_iter().collect(),
            "conditional_expression" => ["body", "alternative"]
                .iter()
                .filter_map(|f| field(node, f))
                .flat_map(|n| self.literals(source, n))
                .collect(),
            "parenthesized_expression" => children(node).first().map(|n| self.literals(source, *n)).unwrap_or_default(),
            "array_creation_expression" => {
                elements(source, node).into_iter().flat_map(|(_, v)| self.literals(source, v)).collect()
            }
            "class_constant_access_expression" => {
                let Some((class, constant)) = source.s(node).split_once("::") else { return vec![] };
                let class = match class {
                    "self" | "static" => self.enclosing(source, node),
                    _ => self.resolve(source, class),
                };
                let found =
                    class.and_then(|c| self.classes.get(&c)?.constants.iter().find(|(name, _)| name == constant));
                found.map(|(_, value)| value.clone()).into_iter().collect()
            }
            // InvoiceStatus::Open->value
            _ if is_property(node) => field(node, "object").map(|o| self.literals(source, o)).unwrap_or_default(),
            _ => vec![],
        }
    }

    /// The cases for which an enum's own method, such as `isOpen()`, is true.
    pub fn cases_where(&self, enum_class: &str, method: &str) -> Vec<String> {
        let Some(method) = self.method(enum_class, method) else { return vec![] };
        let source = method.source;
        let is_this = |n: Option<Node>| n.is_some_and(|n| source.s(n).trim_matches(['(', ')']) == "$this");
        let mut cases = vec![];
        walk(method.node, &mut |n| match n.kind() {
            "function_call_expression" if field(n, "function").is_some_and(|f| source.s(f) == "in_array") => {
                if let [subject, list, ..] = arguments(n).as_slice()
                    && is_this(Some(*subject))
                {
                    cases.extend(self.literals(source, *list));
                }
            }
            "binary_expression" if ["===", "=="].contains(&operator(source, n)) => {
                let (left, right) = (field(n, "left"), field(n, "right"));
                for (a, b) in [(left, right), (right, left)] {
                    if let (true, Some(b)) = (is_this(a), b) {
                        cases.extend(self.literals(source, b));
                    }
                }
            }
            "match_conditional_expression" if field(n, "return_expression").is_some_and(|r| source.s(r) == "true") => {
                let list = field(n, "conditional_expressions").map(children).unwrap_or_default();
                cases.extend(list.into_iter().flat_map(|c| self.literals(source, c)));
            }
            _ => {}
        });
        cases
    }
}

fn qualify(namespace: &str, name: &str) -> String {
    if namespace.is_empty() { name.to_string() } else { format!("{namespace}\\{name}") }
}

fn read_names(source: &Source) -> Names {
    let mut names = Names::default();
    for node in children(source.tree.root_node()) {
        if node.kind() == "namespace_definition" {
            names.namespace = field(node, "name").map(|n| source.s(n).to_string()).unwrap_or_default();
        }
        if node.kind() != "namespace_use_declaration" {
            continue;
        }
        let text = source.s(node).trim_start_matches("use").trim().trim_end_matches(';');
        if text.starts_with("function ") || text.starts_with("const ") {
            continue;
        }
        let (prefix, list) =
            text.split_once('{').map(|(p, l)| (p.trim(), l.trim_end_matches(['}', ' ', '\n']))).unwrap_or(("", text));
        for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let mut parts = item.split_whitespace();
            let class = format!("{prefix}{}", parts.next().unwrap_or("")).trim_start_matches('\\').to_string();
            let alias = parts.nth(1).unwrap_or(last_part(&class)).to_string();
            names.imports.insert(alias, class);
        }
    }
    names
}

fn read_class<'a>(source: &'a Source, node: Node<'a>) -> Option<Class<'a>> {
    let body = field(node, "body")?;
    let mut class = Class {
        name: source.s(field(node, "name")?).to_string(),
        source,
        node,
        is_enum: node.kind() == "enum_declaration",
        methods: HashMap::new(),
        constants: vec![],
        parent: None,
        traits: vec![],
    };
    if let Some(base) = children(node).into_iter().find(|c| c.kind() == "base_clause") {
        class.parent = children(base).first().map(|n| source.s(*n).to_string());
    }
    for item in children(body) {
        match item.kind() {
            "method_declaration" => {
                class.methods.insert(source.s(field(item, "name")?).to_string(), Method { source, node: item });
            }
            "use_declaration" => {
                class.traits.extend(
                    children(item).iter().filter(|c| c.kind().contains("name")).map(|c| source.s(*c).to_string()),
                );
            }
            "const_declaration" => {
                for element in children(item).into_iter().filter(|c| c.kind() == "const_element") {
                    if let [name, .., value] = children(element).as_slice()
                        && let Some(text) = string(source, *value)
                    {
                        class.constants.push((source.s(*name).to_string(), text));
                    }
                }
            }
            "enum_case" => {
                if let (Some(name), Some(text)) =
                    (field(item, "name"), field(item, "value").and_then(|v| string(source, v)))
                {
                    class.constants.push((source.s(name).to_string(), text));
                }
            }
            _ => {}
        }
    }
    Some(class)
}

/// The enum named after a model, for models that do not cast their status.
pub fn enum_by_name<'i>(index: &'i Index, model: &str) -> Option<&'i String> {
    ["Status", "State"]
        .iter()
        .find_map(|end| index.by_short_name(&format!("{model}{end}")))
        .filter(|c| index.classes[*c].is_enum)
}

/// `user_id` for the relation `user`.
pub fn relation_key(relation: &str) -> String {
    format!("{}_id", snake(relation))
}
