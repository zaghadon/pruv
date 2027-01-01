//! PHP syntax, without any knowledge of the application.

use crate::scan::syntax::*;
use tree_sitter::Node;

/// One step of `Invoice::where(...)->lockForUpdate()->findOrFail($id)`.
pub struct Link<'a> {
    pub name: String,
    pub args: Vec<Node<'a>>,
    pub node: Node<'a>,
    /// `->organization` rather than `->organization()`.
    pub is_property: bool,
}

/// Splits a call chain into its root and its steps, first step first.
pub fn chain<'t>(source: &Source, node: Node<'t>) -> (Option<Node<'t>>, Vec<Link<'t>>) {
    let mut links = vec![];
    let mut current = node;
    let root = loop {
        let is_property = is_property(current);
        match current.kind() {
            "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => {}
            _ if is_property => {}
            "parenthesized_expression" => match children(current).first() {
                Some(inner) => {
                    current = *inner;
                    continue;
                }
                None => break None,
            },
            _ => break Some(current),
        }
        let Some(name) = field(current, "name") else { break None };
        links.push(Link { name: source.s(name).to_string(), args: arguments(current), node: current, is_property });
        if current.kind() == "scoped_call_expression" {
            break field(current, "scope");
        }
        match field(current, "object") {
            Some(object) => current = object,
            None => break None,
        }
    };
    links.reverse();
    (root, links)
}

pub fn is_property(node: Node) -> bool {
    matches!(node.kind(), "member_access_expression" | "nullsafe_member_access_expression")
}

pub fn is_member_call(node: Node) -> bool {
    matches!(node.kind(), "member_call_expression" | "nullsafe_member_call_expression")
}

pub fn arguments<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    children_of_arguments(call).into_iter().filter_map(|n| children(n).last().copied()).collect()
}

/// Arguments with their names: `handle($user, note: $text)`.
pub fn named_arguments<'t>(source: &Source, call: Node<'t>) -> Vec<(Option<String>, Node<'t>)> {
    children_of_arguments(call)
        .into_iter()
        .filter_map(|n| Some((field(n, "name").map(|x| source.s(x).to_string()), children(n).last().copied()?)))
        .collect()
}

fn children_of_arguments(call: Node) -> Vec<Node> {
    let list = field(call, "arguments").map(children).unwrap_or_default();
    list.into_iter().filter(|n| n.kind() == "argument").collect()
}

pub fn string(source: &Source, node: Node) -> Option<String> {
    let whole = matches!(node.kind(), "string" | "encapsed_string")
        && children(node).iter().all(|c| c.kind() == "string_content");
    whole.then(|| source.s(node).trim_matches(['"', '\'']).to_string())
}

/// The class in `Invoice::class`, as written.
pub fn class_text<'s>(source: &'s Source, node: Node) -> Option<&'s str> {
    source.s(node).strip_suffix("::class")
}

pub fn last_part(class: &str) -> &str {
    class.rsplit('\\').next().unwrap_or(class)
}

pub fn elements<'t>(source: &Source, array: Node<'t>) -> Vec<(Option<String>, Node<'t>)> {
    if array.kind() != "array_creation_expression" {
        return vec![];
    }
    children(array)
        .into_iter()
        .filter(|n| n.kind() == "array_element_initializer")
        .filter_map(|n| match children(n).as_slice() {
            [value] => Some((None, *value)),
            [key, value] => Some((string(source, *key), *value)),
            _ => None,
        })
        .collect()
}

/// `$project->owner_id` to (`$project`, `owner_id`).
pub fn property<'t>(source: &Source, node: Node<'t>) -> Option<(Node<'t>, String)> {
    is_property(node).then_some(())?;
    Some((field(node, "object")?, source.s(field(node, "name")?).to_string()))
}

/// A readable name for something the scan could not resolve: `$order->invoice` is `invoice`.
pub fn plain_name(source: &Source, node: Node) -> String {
    let text = source.s(node);
    text.rsplit("->").next().unwrap_or(text).trim_matches(['$', '(', ')', '?']).to_string()
}

/// Removes parentheses, casts and assignments around an expression.
pub fn bare(node: Node) -> Node {
    let inner = match node.kind() {
        "parenthesized_expression" => children(node).first().copied(),
        "cast_expression" => field(node, "value"),
        "assignment_expression" => field(node, "right"),
        _ => None,
    };
    inner.map(bare).unwrap_or(node)
}

pub struct Parameter<'t> {
    pub name: String,
    /// The type as written, or an empty string.
    pub kind: String,
    pub default: Option<Node<'t>>,
}

pub fn parameters<'t>(source: &Source, function: Node<'t>) -> Vec<Parameter<'t>> {
    let list = field(function, "parameters").map(children).unwrap_or_default();
    list.into_iter()
        .filter(|p| matches!(p.kind(), "simple_parameter" | "property_promotion_parameter" | "variadic_parameter"))
        .filter_map(|p| {
            Some(Parameter {
                name: source.s(field(p, "name")?).trim_start_matches('$').to_string(),
                kind: field(p, "type").map(|t| source.s(t).to_string()).unwrap_or_default(),
                default: field(p, "default_value"),
            })
        })
        .collect()
}

/// What the request's fate has to do with an expression. `Some(true)`: it is
/// turned away when the expression is true, `Some(false)`: when it is false.
///
/// `returned` answers the same question about the value of the function around it.
pub fn refusal(source: &Source, node: Node, returned: Option<bool>) -> Option<bool> {
    let mut negated = false;
    let mut current = node;
    loop {
        let parent = current.parent()?;
        match parent.kind() {
            "parenthesized_expression" | "argument" | "arguments" => {}
            "binary_expression" if ["&&", "||", "and", "or"].contains(&operator(source, parent)) => {}
            "unary_op_expression" if operator(source, parent) == "!" => negated = !negated,
            "function_call_expression" => {
                return match field(parent, "function").map(|f| source.s(f)) {
                    Some("abort_if" | "throw_if") => Some(!negated),
                    Some("abort_unless" | "throw_unless") => Some(negated),
                    _ => None,
                };
            }
            "if_statement" | "else_if_clause" => {
                let asked = field(parent, "condition") == Some(current);
                return (asked && field(parent, "body").is_some_and(|b| turns_away(source, b))).then_some(!negated);
            }
            "return_statement" | "arrow_function" => return returned.map(|r| r != negated),
            _ => return None,
        }
        current = parent;
    }
}

/// Whether a block does nothing but leave, or ends in an error.
fn turns_away(source: &Source, body: Node) -> bool {
    let inside = if body.kind() == "compound_statement" { children(body) } else { vec![body] };
    let inside: Vec<&str> = inside.into_iter().filter(|n| n.kind() != "comment").map(|n| source.s(n)).collect();
    let Some(last) = inside.last() else { return false };
    let fails = last.starts_with("throw") || last.starts_with("abort(");
    fails || inside.len() == 1 && last.starts_with("return")
}

pub fn join(prefix: &str, path: &str) -> String {
    let path = path.trim_matches('/');
    let prefix = prefix.trim_end_matches('/');
    let joined = if path.is_empty() { prefix.to_string() } else { format!("{prefix}/{path}") };
    if joined.is_empty() {
        "/".into()
    } else if joined.starts_with('/') {
        joined
    } else {
        format!("/{joined}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_paths() {
        assert_eq!(join("/api", "/invoices/{id}"), "/api/invoices/{id}");
        assert_eq!(join("", "teams"), "/teams");
        assert_eq!(join("/api", "/"), "/api");
    }

    #[test]
    fn knows_when_a_condition_turns_a_request_away() {
        let ask = |code: &str| {
            let source = Source::of("t.php", format!("<?php {code}"), &tree_sitter_php::LANGUAGE_PHP.into()).unwrap();
            let mut found = None;
            walk(source.tree.root_node(), &mut |n| {
                if n.kind() == "binary_expression" && source.s(n) == "$a === $b" {
                    found = Some(refusal(&source, n, None));
                }
            });
            found.unwrap()
        };
        assert_eq!(ask("abort_unless($a === $b, 404);"), Some(false));
        assert_eq!(ask("abort_unless($a === $b && $c, 404);"), Some(false));
        assert_eq!(ask("abort_if(! ($a === $b), 404);"), Some(false));
        assert_eq!(ask("abort_if($a === $b, 409);"), Some(true));
        assert_eq!(ask("if ($a === $b) { return false; }"), Some(true));
        assert_eq!(ask("if (! ($a === $b)) { log(); throw new E; }"), Some(false));
        assert_eq!(ask("if ($a === $b) { $x->save(); }"), None);
        assert_eq!(ask("$label = $a === $b ? 'yours' : 'theirs';"), None);
    }
}
