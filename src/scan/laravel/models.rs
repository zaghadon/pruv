//! Eloquent models and the tables that migrations give them.

use super::index::{Index, enum_by_name};
use super::php::*;
use crate::model::{Field, FieldType};
use crate::scan::facts::{Facts, RawModel, is_status_field};
use crate::scan::names::{plural, snake};
use crate::scan::syntax::*;
use std::collections::HashMap;
use tree_sitter::Node;

pub const TENANT_TRAITS: [&str; 5] =
    ["BelongsToTenant", "TenantScoped", "BelongsToTeam", "BelongsToOrganization", "HasTenant"];
const MODEL_PARENTS: [&str; 3] = ["Model", "Authenticatable", "Pivot"];

#[derive(Clone, Default)]
struct Table {
    fields: Vec<Field>,
    /// Column to the table it points at.
    foreign: HashMap<String, String>,
    unique: Vec<Vec<String>>,
}

pub fn read(index: &mut Index, sources: &[Source], facts: &mut Facts) {
    let tables = read_tables(sources);
    let mut classes: Vec<&String> = index.classes.keys().filter(|c| is_model(index, c)).collect();
    classes.sort();

    let mut models: Vec<RawModel> = vec![];
    let mut links: Vec<(usize, String, String)> = vec![];
    let mut status_enums = HashMap::new();
    for full in classes {
        let class = &index.classes[full];
        if models.iter().any(|m| m.name == class.name) {
            facts.questions.push(format!(
                "Two models are called {}. Only one of them is in the binding; {full} is not.",
                class.name
            ));
            continue;
        }
        let source = class.source;
        let mut table = plural(&snake(&class.name));
        let mut casts: HashMap<String, String> = HashMap::new();
        let mut read_casts = |array: Node| {
            for (column, value) in elements(source, array) {
                if let (Some(column), Some(class)) =
                    (column, class_text(source, value).and_then(|c| index.resolve(source, c)))
                {
                    casts.insert(column, class);
                }
            }
        };
        walk(class.node, &mut |n| {
            if n.kind() == "property_element" {
                let value = field(n, "default_value");
                match (field(n, "name").map(|p| source.s(p)), value) {
                    (Some("$table"), Some(v)) => table = string(source, v).unwrap_or(table.clone()),
                    (Some("$casts"), Some(v)) => read_casts(v),
                    _ => {}
                }
            }
        });
        if let Some(array) = class.methods.get("casts").and_then(|m| first(m.node, &["array_creation_expression"])) {
            read_casts(array);
        }
        let route_key = class
            .methods
            .get("getRouteKeyName")
            .and_then(|m| first(m.node, &["string", "encapsed_string"]))
            .and_then(|n| string(source, n));
        let Table { fields, foreign, unique } = tables.get(&table).cloned().unwrap_or_default();
        let status = fields.iter().find(|f| is_status_field(&f.name));
        let status_enum = status
            .and_then(|f| casts.get(&f.name))
            .filter(|c| index.classes[*c].is_enum)
            .or_else(|| status.and_then(|_| enum_by_name(index, &class.name)));
        let own = class.constants.iter().filter(|(n, _)| n.starts_with("STATUS_") || n.starts_with("STATE_"));
        let mut states: Vec<String> = match status_enum {
            Some(found) => index.classes[found].constants.iter().map(|(_, v)| v.clone()).collect(),
            None => own.map(|(_, v)| v.clone()).collect(),
        };
        if let Some(column) = status.filter(|_| states.is_empty()) {
            states = column.values.clone();
        }
        if let Some(found) = status_enum {
            status_enums.insert(class.name.clone(), found.clone());
        }
        if fields.is_empty() {
            facts
                .questions
                .push(format!("{}: no migration creates the table `{table}`, so its columns are unknown.", class.name));
        }
        links.extend(foreign.into_iter().map(|(column, target)| (models.len(), column, target)));
        let says_final = ["isFinal", "isTerminal", "isSettled", "isFinished", "isClosed"];
        let final_states = status_enum
            .and_then(|found| says_final.iter().map(|m| index.cases_where(found, m)).find(|cases| !cases.is_empty()))
            .unwrap_or_default();
        models.push(RawModel {
            final_states,
            name: class.name.clone(),
            class: Some(full.clone()),
            table,
            at: source.at(class.node),
            fields,
            states,
            scopes: vec![],
            scope_unread: false,
            route_key,
            unique,
        });
    }
    for (model, column, table) in links {
        let target = models.iter().find(|m| m.table == table).map(|m| m.name.clone());
        if let Some(field) = models[model].fields.iter_mut().find(|f| f.name == column) {
            field.references = target;
        }
    }
    index.models = models;
    index.status_enums = status_enums;
}

fn is_model(index: &Index, class: &str) -> bool {
    let found = &index.classes[class];
    if found.node.kind() != "class_declaration"
        || children_text(found.source, found.node, "abstract_modifier") == "abstract"
    {
        return false;
    }
    MODEL_PARENTS.iter().any(|p| index.extends(class, p))
        || (found.source.rel.contains("Models/") && found.parent.is_some())
}

fn children_text(source: &Source, node: Node, kind: &str) -> String {
    let inside = field(node, "body").map(children).unwrap_or_default();
    children(node).into_iter().chain(inside).filter(|c| c.kind() == kind).map(|c| source.s(c)).collect()
}

// ------------------------------------------------------------------ migrations

fn read_tables(sources: &[Source]) -> HashMap<String, Table> {
    let mut tables: HashMap<String, Table> = HashMap::new();
    for source in sources.iter().filter(|s| s.rel.contains("migrations/")) {
        walk(source.tree.root_node(), &mut |node| {
            if node.kind() != "scoped_call_expression"
                || field(node, "scope").map(|s| source.s(s)) != Some("Schema")
                || undoes(source, node)
            {
                return;
            }
            let args = arguments(node);
            let Some(table) = args.first().and_then(|a| string(source, *a)) else { return };
            if field(node, "name").is_some_and(|n| source.s(n) == "rename") {
                if let (Some(to), Some(known)) = (args.get(1).and_then(|a| string(source, *a)), tables.remove(&table)) {
                    tables.insert(to, known);
                }
            } else if let Some(body) = args.get(1) {
                read_columns(source, *body, tables.entry(table).or_default());
            }
        });
    }
    tables
}

/// A migration's `down` describes the table as it was before.
fn undoes(source: &Source, node: Node) -> bool {
    let mut current = node.parent();
    while let Some(n) = current {
        if n.kind() == "method_declaration" {
            return field(n, "name").is_some_and(|x| source.s(x) == "down");
        }
        current = n.parent();
    }
    false
}

fn read_columns(source: &Source, body: Node, table: &mut Table) {
    walk(body, &mut |node| {
        if node.kind() != "expression_statement" {
            return;
        }
        let Some(call) = children(node).first().copied() else { return };
        let (root, links) = chain(source, call);
        if root.map(|r| source.s(r)) != Some("$table") || links.is_empty() {
            return;
        }
        let kind = links[0].name.as_str();
        let args = &links[0].args;
        let name = args.first().and_then(|a| string(source, *a));
        let has = |m: &str| links.iter().any(|l| l.name == m);
        let loose = has("nullable") || has("default") || has("useCurrent");
        let fields = &mut table.fields;
        let mut push = |name: &str, kind: FieldType, required: bool, values: Vec<String>| {
            if !fields.iter().any(|f| f.name == name) {
                fields.push(Field { name: name.into(), kind, required, references: None, values });
            }
        };
        // `unique('a')`, `unique(['a', 'b'])`, and `string('a')->unique()`.
        let columns: Vec<String> = match args.first() {
            Some(list) if list.kind() == "array_creation_expression" => {
                elements(source, *list).into_iter().filter_map(|(_, v)| string(source, v)).collect()
            }
            _ => name.iter().cloned().collect(),
        };
        if (kind == "unique" || kind == "primary" || has("unique")) && !columns.is_empty() {
            table.unique.push(columns.clone());
        }
        if kind == "dropUnique" {
            let named = |index: &[String]| name.as_ref().is_some_and(|n| n.contains(&index.join("_")));
            table.unique.retain(|index| *index != columns && !named(index));
        }
        match kind {
            "id" | "bigIncrements" | "increments" => {
                push(name.as_deref().unwrap_or("id"), FieldType::Int, false, vec![])
            }
            "timestamps" | "timestampsTz" | "nullableTimestamps" => {
                push("created_at", FieldType::Date, false, vec![]);
                push("updated_at", FieldType::Date, false, vec![]);
            }
            "softDeletes" | "softDeletesTz" => push("deleted_at", FieldType::Date, false, vec![]),
            "morphs" | "nullableMorphs" => {
                let Some(name) = name else { return };
                push(&format!("{name}_type"), FieldType::Text, kind == "morphs", vec![]);
                push(&format!("{name}_id"), FieldType::Int, kind == "morphs", vec![]);
            }
            "dropColumn" | "dropConstrainedForeignId" => {
                let listed = args.iter().flat_map(|a| elements(source, *a)).filter_map(|(_, v)| string(source, v));
                let gone: Vec<String> = args.iter().filter_map(|a| string(source, *a)).chain(listed).collect();
                fields.retain(|f| !gone.contains(&f.name));
                table.unique.retain(|index| !index.iter().any(|c| gone.contains(c)));
            }
            "renameColumn" => {
                if let (Some(from), Some(to)) = (name, args.get(1).and_then(|a| string(source, *a))) {
                    if let Some(target) = table.foreign.remove(&from) {
                        table.foreign.insert(to.clone(), target);
                    }
                    for column in table.unique.iter_mut().flatten().filter(|c| **c == from) {
                        column.clone_from(&to);
                    }
                    if let Some(field) = fields.iter_mut().find(|f| f.name == from) {
                        field.name = to;
                    }
                }
            }
            "foreignIdFor" => {
                if let Some(class) = args.first().and_then(|a| class_text(source, *a)).map(last_part) {
                    let column = args.get(1).and_then(|a| string(source, *a)).unwrap_or(format!("{}_id", snake(class)));
                    push(&column, FieldType::Int, !loose, vec![]);
                    table.foreign.insert(column, plural(&snake(class)));
                }
            }
            "foreign" => {
                let on =
                    links.iter().find(|l| l.name == "on").and_then(|l| l.args.first()).and_then(|a| string(source, *a));
                if let (Some(column), Some(on)) = (name, on) {
                    table.foreign.insert(column, on);
                }
            }
            "rememberToken" => push("remember_token", FieldType::Text, false, vec![]),
            "unique" | "index" | "primary" | "fullText" | "spatialIndex" | "after" | "comment" | "engine"
            | "charset" => {}
            _ if kind.starts_with("drop") => {}
            _ => {
                let Some(name) = name else { return };
                let column_kind = match kind {
                    k if k.starts_with("foreignU") || k.contains("uuid") || k.contains("ulid") => FieldType::Uuid,
                    k if k.starts_with("foreign") => FieldType::Int,
                    k if k.to_lowercase().contains("integer") => FieldType::Int,
                    "decimal" | "float" | "double" => FieldType::Decimal,
                    "boolean" => FieldType::Bool,
                    k if k.contains("date") || k.contains("time") => FieldType::Date,
                    "json" | "jsonb" => FieldType::Json,
                    _ => FieldType::Text,
                };
                let values = match args.get(1).filter(|_| kind == "enum") {
                    Some(list) => elements(source, *list).into_iter().filter_map(|(_, v)| string(source, v)).collect(),
                    None => vec![],
                };
                push(&name, column_kind, !loose, values);
                if let Some(link) = links.iter().find(|l| l.name == "constrained") {
                    let on = link
                        .args
                        .first()
                        .and_then(|a| string(source, *a))
                        .unwrap_or(plural(name.trim_end_matches("_id")));
                    table.foreign.insert(name, on);
                }
            }
        }
    });
}
