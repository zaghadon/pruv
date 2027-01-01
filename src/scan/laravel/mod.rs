//! Laravel with Eloquent.

mod handlers;
mod index;
mod models;
mod php;
mod routes;

use super::facts::*;
use super::infer::find_principal;
use super::syntax::*;
use anyhow::Result;
use handlers::{Frame, Holding, MAX_CALL_DEPTH, enclosing_method};
use index::{Held, Index, Scope};
use php::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tree_sitter::Node;

/// Packages that register routes of their own.
const ROUTE_PACKAGES: [&str; 7] = [
    "laravel/fortify",
    "laravel/jetstream",
    "laravel/passport",
    "laravel/nova",
    "filament/filament",
    "laravel/cashier",
    "laravel/folio",
];

pub fn detect(root: &Path) -> bool {
    root.join("artisan").exists()
        || (root.join("app/Http/Controllers").is_dir() && root.join("routes").is_dir())
        || composer(root).contains("laravel/framework")
}

fn composer(root: &Path) -> String {
    std::fs::read_to_string(root.join("composer.json")).unwrap_or_default()
}

pub fn scan(root: &Path, files: &[PathBuf]) -> Result<Facts> {
    let language = tree_sitter_php::LANGUAGE_PHP.into();
    let mut sources = Vec::new();
    for file in files.iter().filter(|f| f.extension().is_some_and(|e| e == "php")) {
        sources.push(Source::parse(root, file, &language)?);
    }
    let mut facts = Facts::default();
    let mut index = Index::build(&sources);
    models::read(&mut index, &sources, &mut facts);
    facts.models = index.models.clone();
    index.principal = find_principal(&facts);
    let scopes: Vec<(Vec<String>, bool)> =
        index.models.iter().map(|m| index.own_limits(m.class.as_deref().unwrap_or(""))).collect();
    for (model, (columns, unread)) in index.models.iter_mut().zip(scopes) {
        (model.scopes, model.scope_unread) = (columns, unread);
    }
    facts.models = index.models.clone();
    for source in &sources {
        find_roles(&index, source, &mut facts);
        if source.rel.contains("Policies/") {
            read_policy(&index, source, &mut facts);
        }
    }
    routes::read(&index, &sources, &mut facts);
    for source in sources.iter().filter(|s| !s.rel.starts_with("database/") && !s.rel.starts_with("routes/")) {
        find_left_states(&index, source, &mut facts);
    }
    let composer = composer(root);
    let packages: Vec<&str> = ROUTE_PACKAGES.into_iter().filter(|p| composer.contains(&format!("\"{p}\""))).collect();
    if !packages.is_empty() {
        facts.questions.push(format!(
            "{} can add routes of its own. Only routes defined in the application were read.",
            packages.join(", ")
        ));
    }
    Ok(facts)
}

/// Methods that ask for one state and write another. Pages, commands and jobs
/// move records too, so a state no route leaves is not final for that alone.
fn find_left_states<'a>(index: &Index<'a>, source: &'a Source, facts: &mut Facts) {
    walk(source.tree.root_node(), &mut |node| {
        if node.kind() != "method_declaration" {
            return;
        }
        let typed = parameters(source, node).into_iter().filter_map(|p| Some((p.name, index.typed(source, &p.kind)?)));
        let this = index.enclosing(source, node).unwrap_or_default();
        // At full depth: every method is read by itself, so there is no need to follow calls.
        let frame = Frame {
            source,
            this,
            scope: typed.collect(),
            depth: MAX_CALL_DEPTH,
            function: node,
            returned: None,
            hold: Holding::default(),
        };
        let mut read = RawRoute::default();
        index.read_body(node, frame, &mut Visited::default(), &mut read);
        for asked in read.status_accepts {
            if read.status_writes.iter().any(|w| w.subject == asked.subject && w.state != asked.state) {
                facts.left_states.push(asked);
            }
        }
    });
}

// ------------------------------------------------------------------ roles and policies

/// Comparisons of the signed-in user's role. A `role` on anything else, such as
/// a reward or an invitation, says nothing about who may do what.
fn find_roles(index: &Index, source: &Source, facts: &mut Facts) {
    walk(source.tree.root_node(), &mut |node| {
        let mut compared: Vec<(Node, Node)> = vec![];
        if node.kind() == "binary_expression" && ["===", "==", "!==", "!="].contains(&operator(source, node)) {
            if let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) {
                compared = vec![(left, right), (right, left)];
            }
        } else if node.kind() == "function_call_expression"
            && field(node, "function").is_some_and(|f| source.s(f) == "in_array")
            && let [subject, list, ..] = arguments(node).as_slice()
        {
            compared.push((*subject, *list));
        }
        let mut roles: Vec<String> = vec![];
        for (subject, value) in compared {
            if property(source, subject).is_some_and(|(o, p)| p == "role" && is_user(index, source, o)) {
                roles.extend(index.literals(source, value));
            }
        }
        // $user->hasRole('admin')
        if is_member_call(node)
            && field(node, "name").is_some_and(|n| ["hasRole", "hasAnyRole"].contains(&source.s(n)))
            && field(node, "object").is_some_and(|o| is_user(index, source, o))
        {
            roles.extend(arguments(node).into_iter().flat_map(|a| index.literals(source, a)));
        }
        let class = index.enclosing(source, node).unwrap_or_default();
        for role in roles {
            facts.role_signs.push(RoleSign {
                role,
                place: format!("{}::{}", last_part(&class), enclosing_method(source, node)),
                file: source.rel.clone(),
                in_policy: source.rel.contains("Policies/"),
            });
        }
    });
}

/// Whether an expression is a user: by its name, its declared type, or because it is `$this` on the user model.
fn is_user(index: &Index, source: &Source, node: Node) -> bool {
    let text = source.s(node);
    if text == "$this" {
        let class = index.enclosing(source, node);
        return class.is_some() && index.principal.as_ref().and_then(|p| index.class_of_model(p)) == class.as_deref();
    }
    let mut current = Some(node);
    while let Some(n) = current {
        if let Some(p) = parameters(source, n).iter().find(|p| Some(p.name.as_str()) == text.strip_prefix('$')) {
            return matches!((index.typed(source, &p.kind), &index.principal), (Some(Held::Model(m)), Some(user)) if m == *user);
        }
        current = n.parent();
    }
    let name = plain_name(source, node);
    ["user", "currentUser", "authUser"].contains(&name.as_str()) || text.ends_with("user()")
}

fn read_policy(index: &Index, source: &Source, facts: &mut Facts) {
    walk(source.tree.root_node(), &mut |node| {
        if node.kind() != "method_declaration" {
            return;
        }
        let (Some(name), Some(class)) = (field(node, "name").map(|n| source.s(n)), index.enclosing(source, node))
        else {
            return;
        };
        for (mut sign, by_owner) in user_comparisons(index, source, node, &class, &mut HashSet::new()) {
            sign.name = format!("{}::{name}", last_part(&class));
            if by_owner { &mut facts.owner_signs } else { &mut facts.tenant_signs }.push(sign);
        }
    });
}

/// Follows `$this->update($user, $project)` so a policy method that delegates
/// to another one is still recognised.
///
/// Returns comparisons of a record's key with the user's id, and with other
/// values of the user's.
fn user_comparisons<'a>(
    index: &Index<'a>,
    source: &'a Source,
    node: Node<'a>,
    class: &str,
    visited: &mut HashSet<usize>,
) -> Vec<(OwnerSign, bool)> {
    let mut found = vec![];
    if !visited.insert(node.id()) {
        return found;
    }
    let mut scope = Scope::new();
    for (i, p) in parameters(source, node).into_iter().enumerate() {
        match index.typed(source, &p.kind) {
            Some(Held::Model(m)) if i == 0 && Some(&m) == index.principal.as_ref() => scope.insert(p.name, Held::Me),
            Some(held) => scope.insert(p.name, held),
            None => None,
        };
    }
    let frame = Frame {
        source,
        this: class.to_string(),
        scope,
        depth: 0,
        function: node,
        returned: None,
        hold: Holding::default(),
    };
    let mut delegates = vec![];
    // Every other way to a yes has to be about the user's role.
    let mut returned = vec![];
    walk(node, &mut |n| {
        if n.kind() == "return_statement" {
            returned.push(source.s(n).trim_start_matches("return").trim_matches([' ', ';']).to_string());
        }
    });
    let firm = |n: Node, equal: bool| {
        let text = source.s(n);
        let others = returned.iter().all(|r| {
            ["false", "null"].contains(&r.as_str())
                || r.contains(text)
                || is_about_role(r)
                || r.starts_with("Response::deny")
        });
        refused(source, n, Some(false)).is_some_and(|when| {
            when != equal
                && settles(source, n, when, &is_about_role)
                && (others || when)
                && enclosing_branch(source, n, &is_about_role).is_none()
        })
    };
    let sign = |(subject, key): (String, String), n: Node, equal: bool| OwnerSign {
        subject,
        key,
        name: String::new(),
        at: source.at(n),
        firm: firm(n, equal),
        effect: Effect::Answers,
        row: None,
    };
    walk(node, &mut |n| match n.kind() {
        "binary_expression" => {
            let (Some(left), Some(right)) = (field(n, "left"), field(n, "right")) else { return };
            for (a, b) in [(left, right), (right, left)] {
                let equal = ["===", "=="].contains(&operator(source, n));
                match index.owner_key(&frame, a, b) {
                    Some(pair) => found.push((sign(pair, n, equal), true)),
                    None => found.extend(index.shared_key(&frame, a, b).map(|pair| (sign(pair, n, equal), false))),
                }
            }
        }
        _ if is_member_call(n) => {
            let (Some(object), Some(name)) = (field(n, "object"), field(n, "name").map(|x| source.s(x))) else {
                return;
            };
            if source.s(object) == "$this" {
                delegates.push(name.to_string());
            }
            // $project->owner->is($user)
            if name == "is"
                && let Some((record, relation)) = property(source, object)
            {
                let key = index::relation_key(&relation);
                found.push((sign((plain_name(source, record), key), n, true), true));
            }
        }
        _ => {}
    });
    for name in delegates {
        if let Some(method) = index.method(class, &name) {
            found.extend(user_comparisons(index, method.source, method.node, class, visited));
        }
    }
    found
}
