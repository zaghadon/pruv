//! Name conventions shared by both stacks.

/// `organizationId`, `OrganizationId` and `organization_id` all become `organization_id`.
pub fn snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if *c == '-' || *c == ' ' {
            out.push('_');
            continue;
        }
        if c.is_uppercase() {
            let after_lower = i > 0 && (chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit());
            let ends_acronym =
                i > 0 && chars[i - 1].is_uppercase() && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if after_lower || ends_acronym {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(*c);
        }
    }
    out
}

pub fn singular(word: &str) -> String {
    let w = word;
    for (plural, single) in [("people", "person"), ("children", "child"), ("statuses", "status")] {
        if let Some(stem) = w.strip_suffix(plural) {
            return format!("{stem}{single}");
        }
    }
    if let Some(stem) = w.strip_suffix("ies") {
        return format!("{stem}y");
    }
    for suffix in ["sses", "shes", "ches", "xes", "zes"] {
        if w.ends_with(suffix) {
            return w[..w.len() - 2].to_string();
        }
    }
    if w.ends_with("ss") || w.ends_with("us") || w.ends_with("is") {
        return w.to_string();
    }
    w.strip_suffix('s').unwrap_or(w).to_string()
}

pub fn plural(word: &str) -> String {
    if let Some(stem) = word.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        return format!("{stem}ies");
    }
    if ["s", "x", "z", "ch", "sh"].iter().any(|s| word.ends_with(s)) {
        return format!("{word}es");
    }
    format!("{word}s")
}

/// True when `word` (a path segment, variable or relation) names `model`.
pub fn names_model(word: &str, model: &str) -> bool {
    let word = snake(word);
    let model = snake(model);
    word == model || singular(&word) == model || word == plural(&model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_names() {
        assert_eq!(snake("organizationId"), "organization_id");
        assert_eq!(snake("APIKey"), "api_key");
        assert_eq!(snake("Invoice"), "invoice");
        assert_eq!(singular("companies"), "company");
        assert_eq!(singular("addresses"), "address");
        assert_eq!(singular("invoices"), "invoice");
        assert_eq!(singular("status"), "status");
        assert_eq!(plural("company"), "companies");
        assert_eq!(plural("project"), "projects");
        assert!(names_model("work-orders", "WorkOrder"));
        assert!(names_model("invoice", "Invoice"));
        assert!(!names_model("payments", "Invoice"));
    }
}
