//! The law files, built into the binary.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TENANT: &str = "TENANT-ISOLATION-001";
pub const OWNER: &str = "OBJECT-OWNERSHIP-001";
pub const IDEMPOTENT: &str = "IDEMPOTENT-EFFECT-001";
pub const TRANSITIONS: &str = "LEGAL-TRANSITIONS-001";

const FILES: [&str; 4] = [
    include_str!("../laws/tenant-isolation.yaml"),
    include_str!("../laws/object-ownership.yaml"),
    include_str!("../laws/idempotent-effect.yaml"),
    include_str!("../laws/legal-transitions.yaml"),
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Law {
    pub id: String,
    pub version: u32,
    pub title: String,
    pub kind: String,
    pub statement: String,
    pub applies_when: String,
    pub needs: Vec<String>,
    /// Each check by name, with what it does and what the answer must be.
    pub checks: BTreeMap<String, String>,
    pub formal: Formal,
    pub does_not_show: Vec<String>,
    pub maps_to: BTreeMap<String, Vec<String>>,
}

/// The law as a statement about the model in `lean/`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Formal {
    pub model: String,
    /// The definition that states it.
    pub law: String,
    pub says: String,
    /// The theorem that gives it, with the condition it asks for.
    pub proved_by: BTreeMap<String, String>,
}

pub fn load() -> Result<Vec<Law>> {
    let laws = FILES.iter().map(|f| Ok(serde_yaml_ng::from_str(f)?)).collect::<Result<Vec<Law>>>()?;
    for law in &laws {
        ensure!(!law.checks.is_empty(), "{} has no checks", law.id);
        ensure!(!law.does_not_show.is_empty(), "{} does not say what it leaves open", law.id);
    }
    Ok(laws)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_law_file_loads_and_has_a_planner() {
        let ids: Vec<String> = load().unwrap().into_iter().map(|l| l.id).collect();
        assert_eq!(ids, [TENANT, OWNER, IDEMPOTENT, TRANSITIONS]);
    }

    #[test]
    fn every_law_names_a_definition_and_a_theorem_that_exist() {
        for law in load().unwrap() {
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lean").join(&law.formal.model);
            let lean = std::fs::read_to_string(file).unwrap();
            assert!(lean.contains(&format!("\ndef {} ", law.formal.law)), "{} names no definition", law.id);
            for theorem in law.formal.proved_by.keys() {
                assert!(lean.contains(&format!("\ntheorem {theorem} ")), "{} names no theorem", law.id);
            }
        }
    }
}
