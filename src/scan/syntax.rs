//! Small helpers over tree-sitter.

use anyhow::{Context, Result};
use std::path::Path;
use tree_sitter::{Language, Node, Parser, Tree};

pub struct Source {
    /// Path relative to the application root, with forward slashes.
    pub rel: String,
    pub text: String,
    pub tree: Tree,
}

impl Source {
    pub fn parse(root: &Path, path: &Path, language: &Language) -> Result<Source> {
        let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        Source::of(&rel, String::from_utf8_lossy(&bytes).into_owned(), language)
    }

    pub fn of(rel: &str, text: String, language: &Language) -> Result<Source> {
        let mut parser = Parser::new();
        parser.set_language(language)?;
        let tree = parser.parse(&text, None).context("the parser gave up")?;
        Ok(Source { rel: rel.into(), text, tree })
    }

    pub fn s(&self, node: Node) -> &str {
        &self.text[node.byte_range()]
    }

    pub fn at(&self, node: Node) -> String {
        format!("{}:{}", self.rel, line(node))
    }
}

pub fn line(node: Node) -> usize {
    node.start_position().row + 1
}

/// Visits `node` and everything below it, in source order.
pub fn walk<'t>(node: Node<'t>, visit: &mut dyn FnMut(Node<'t>)) {
    visit(node);
    for child in children(node) {
        walk(child, visit);
    }
}

pub fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

pub fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

/// The operator of a binary or unary expression.
pub fn operator<'s>(source: &'s Source, node: Node) -> &'s str {
    field(node, "operator").map(|n| source.s(n)).unwrap_or("")
}

/// Finds the first node of `kind` at or below `node`.
pub fn first<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    if kinds.contains(&node.kind()) {
        return Some(node);
    }
    children(node).into_iter().find_map(|c| first(c, kinds))
}

/// Whether a comparison settles the condition around it. In
/// `status === "open" || isAdmin` it does not: the other half can let the
/// request through. `turned_away_when` is the value that turns it away, and
/// `harmless` says which other halves do not matter.
pub fn settles(source: &Source, node: Node, turned_away_when: bool, harmless: &dyn Fn(&str) -> bool) -> bool {
    let mut when = turned_away_when;
    let mut current = node;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "parenthesized_expression" | "argument" | "arguments" => {}
            "unary_op_expression" | "unary_expression" if operator(source, parent) == "!" => when = !when,
            "binary_expression" => {
                let weak = match operator(source, parent) {
                    "&&" | "and" => when,
                    "||" | "or" => !when,
                    _ => return true,
                };
                if weak && children(parent).into_iter().any(|c| c != current && !harmless(source.s(c))) {
                    return false;
                }
            }
            _ => return true,
        }
        current = parent;
    }
    true
}

/// Whether a part of a condition is itself about a status.
pub fn is_about_status(text: &str) -> bool {
    [">status", ">state", ".status", ".state"].iter().any(|s| text.contains(s))
}

/// The body of the `if` whose condition needs this expression to be true.
pub fn body_it_guards<'t>(source: &Source, node: Node<'t>) -> Option<Node<'t>> {
    let mut current = node;
    loop {
        let parent = current.parent()?;
        match parent.kind() {
            "parenthesized_expression" | "argument" | "arguments" => {}
            "binary_expression" if ["&&", "and", "||", "or"].contains(&operator(source, parent)) => {}
            "if_statement" | "else_if_clause" => {
                let asked = field(parent, "condition") == Some(current);
                return field(parent, "body").or(field(parent, "consequence")).filter(|_| asked);
            }
            _ => return None,
        }
        current = parent;
    }
}

/// The `try` bodies around a node whose `catch` can go on as if nothing was thrown.
pub fn caught_in<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut found = vec![];
    let mut current = node;
    while let Some(parent) = current.parent() {
        let catches = || children(parent).iter().any(|c| c.kind() == "catch_clause");
        if parent.kind() == "try_statement" && field(parent, "body") == Some(current) && catches() {
            found.push(current);
        }
        current = parent;
    }
    found
}

/// The innermost function around a node.
pub fn function_around<'t>(node: Node<'t>) -> Option<Node<'t>> {
    let mut current = node.parent();
    while let Some(n) = current.filter(|n| !FUNCTIONS.contains(&n.kind())) {
        current = n.parent();
    }
    current.filter(|n| n.kind() != "class_declaration")
}

/// The call that a function is handed to, and the name of what is called.
pub fn handed_to<'s, 't>(source: &'s Source, function: Node<'t>) -> Option<(Node<'t>, &'s str)> {
    let mut up = function.parent();
    while let Some(list) = up.filter(|n| matches!(n.kind(), "argument" | "arguments")) {
        up = list.parent();
    }
    let call = up.filter(|n| n.kind().ends_with("call_expression"))?;
    let name = field(call, "name").or(field(call, "function")).map(|n| source.s(n)).unwrap_or("");
    Some((call, name.rsplit('.').next().unwrap_or("")))
}

const FUNCTIONS: [&str; 8] = [
    "method_declaration",
    "function_definition",
    "anonymous_function",
    "arrow_function",
    "function_declaration",
    "method_definition",
    "function_expression",
    "class_declaration",
];

/// The innermost part of the function around a node that may be skipped, such
/// as the body of an `if`. A condition that is `harmless` does not count.
pub fn enclosing_branch<'t>(source: &Source, node: Node<'t>, harmless: &dyn Fn(&str) -> bool) -> Option<Node<'t>> {
    let mut current = node;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "if_statement" | "else_if_clause" | "while_statement" | "conditional_expression" | "ternary_expression" => {
                let condition = field(parent, "condition");
                if condition != Some(current) && !condition.is_some_and(|c| harmless(source.s(c))) {
                    return Some(current);
                }
            }
            "switch_statement"
            | "switch_case"
            | "case_statement"
            | "match_conditional_expression"
            | "for_statement"
            | "foreach_statement"
            | "for_in_statement"
            | "catch_clause"
            | "do_statement" => return Some(current),
            "anonymous_function" | "arrow_function" | "function_expression" => {
                // A function handed to a call runs when that call says so.
                let runs_once = ["transaction", "$transaction", "tap", "retry", "value", "block"];
                if !handed_to(source, parent).is_some_and(|(_, name)| runs_once.contains(&name)) {
                    // One that is in no other function is where reading starts.
                    return function_around(parent).map(|_| parent);
                }
            }
            kind if FUNCTIONS.contains(&kind) => return None,
            _ => {}
        }
        current = parent;
    }
    None
}
