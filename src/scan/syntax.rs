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
