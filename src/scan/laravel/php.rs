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

/// How a condition turns a request away.
pub struct Refusal<'t> {
    /// The value of the expression that does. For an answer, whether it is
    /// turned around on its way to the caller.
    pub when: bool,
    pub leave: Leave<'t>,
}

pub enum Leave<'t> {
    /// Throws or aborts, in this block if it has one.
    Throws(Option<Node<'t>>),
    /// Leaves the function around it from this block, with a plain `true` or
    /// with something empty if that is what it returns.
    Returns { function: Node<'t>, value: Option<bool>, block: Node<'t> },
    /// The expression is what the function returns, so its caller decides.
    Answers(Node<'t>),
}

/// What the request's fate has to do with an expression, as far as its own
/// function tells.
pub fn refusal<'t>(source: &Source, node: Node<'t>) -> Option<Refusal<'t>> {
    let mut negated = false;
    let mut current = node;
    loop {
        let parent = current.parent()?;
        match parent.kind() {
            "parenthesized_expression" | "argument" | "arguments" => {}
            "binary_expression" if ["&&", "||", "and", "or"].contains(&operator(source, parent)) => {}
            "unary_op_expression" if operator(source, parent) == "!" => negated = !negated,
            "function_call_expression" => {
                let when = match field(parent, "function").map(|f| source.s(f)) {
                    Some("abort_if" | "throw_if") => !negated,
                    Some("abort_unless" | "throw_unless") => negated,
                    _ => return None,
                };
                return Some(Refusal { when, leave: Leave::Throws(None) });
            }
            "if_statement" | "else_if_clause" => {
                let asked = field(parent, "condition") == Some(current);
                let leave = turns_away(source, field(parent, "body")?)?;
                return asked.then_some(Refusal { when: !negated, leave });
            }
            "return_statement" | "arrow_function" => {
                let function = if parent.kind() == "arrow_function" { parent } else { function_around(parent)? };
                // The value of `DB::transaction(fn () => ...)` is the value of the function.
                if let Some((call, "transaction" | "value")) = handed_to(source, function)
                    && call.parent().is_some_and(|p| p.kind() != "binary_expression")
                {
                    current = call;
                    continue;
                }
                return Some(Refusal { when: negated, leave: Leave::Answers(function) });
            }
            _ => return None,
        }
        current = parent;
    }
}

/// The value of an expression that turns the request away, for a function whose
/// answer does so when it is `returned`.
pub fn refused(source: &Source, node: Node, returned: Option<bool>) -> Option<bool> {
    let found = refusal(source, node)?;
    match found.leave {
        Leave::Answers(_) => returned.map(|r| r != found.when),
        _ => Some(found.when),
    }
}

/// Whether a block does nothing but leave, or ends in an error.
fn turns_away<'t>(source: &Source, block: Node<'t>) -> Option<Leave<'t>> {
    let inside = if block.kind() == "compound_statement" { children(block) } else { vec![block] };
    let inside: Vec<Node> = inside.into_iter().filter(|n| n.kind() != "comment").collect();
    let last = source.s(*inside.last()?);
    if last.starts_with("throw") || last.starts_with("abort(") {
        return Some(Leave::Throws(Some(block)));
    }
    if inside.len() != 1 || !last.starts_with("return") {
        return None;
    }
    let value = match last.trim_start_matches("return").trim_matches([' ', ';']).to_lowercase().as_str() {
        "true" => Some(true),
        "" | "false" | "null" | "[]" => Some(false),
        _ => None,
    };
    Some(Leave::Returns { function: function_around(block).unwrap_or(block), value, block })
}

/// Whether a block changes records.
pub fn acts(source: &Source, block: Node) -> bool {
    let text = source.s(block);
    ["->update(", "->delete(", "->save(", "->create(", "::create(", "->forceDelete(", "->increment(", "::destroy("]
        .iter()
        .any(|w| text.contains(w))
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
                    found = Some(refused(&source, n, None));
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
