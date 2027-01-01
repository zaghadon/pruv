//! Runs the generated tests and collects what each check found.

use crate::emit::test_dir;
use crate::model::Stack;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Violated,
    Inconclusive,
    Held,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub outcome: Outcome,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub ms: u64,
    #[serde(default)]
    pub trace: Vec<Value>,
}

pub struct Options {
    pub base_url: Option<String>,
    pub allow_remote: bool,
    pub actors: PathBuf,
}

pub fn run(root: &Path, stack: Stack, options: &Options) -> Result<Vec<Finding>> {
    let results = std::env::temp_dir().join(format!("pruv-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&results);
    let dir = test_dir(root, stack);

    let mut command = match stack {
        Stack::NextjsPrisma => {
            let url = options.base_url.as_deref().context(
                "a Next.js app is checked while it runs. Start it, then pass --base-url http://127.0.0.1:<port>",
            )?;
            let mut tests: Vec<PathBuf> = std::fs::read_dir(&dir)?
                .filter_map(|e| Some(e.ok()?.path()))
                .filter(|p| p.to_string_lossy().ends_with(".test.mjs"))
                .collect();
            tests.sort();
            let mut c = Command::new("node");
            c.arg("--test").args(tests).env("PRUV_BASE_URL", url);
            if options.allow_remote {
                c.env("PRUV_ALLOW_REMOTE", "1");
            }
            c
        }
        Stack::LaravelEloquent => {
            let phpunit = root.join("vendor/bin/phpunit");
            if !phpunit.exists() {
                bail!("vendor/bin/phpunit is missing. Run `composer require --dev phpunit/phpunit` in the app");
            }
            let mut c = Command::new("php");
            c.arg("vendor/bin/phpunit");
            // The project's own configuration names its test database.
            match ["phpunit.xml", "phpunit.xml.dist"].iter().find(|f| root.join(f).exists()) {
                Some(file) => c.args(["--configuration", file]),
                None => c.args(["--no-configuration", "--bootstrap", "vendor/autoload.php"]),
            };
            c.arg("tests/Pruv").env("APP_ENV", "testing");
            c
        }
    };
    let output = command
        .current_dir(root)
        .env("PRUV_ACTORS", &options.actors)
        .env("PRUV_RESULTS", &results)
        .output()
        .with_context(|| format!("cannot start {:?}", command.get_program()))?;

    let text = std::fs::read_to_string(&results).unwrap_or_default();
    let _ = std::fs::remove_file(&results);
    let findings = text
        .lines()
        .map(|l| serde_json::from_str(l).context("unreadable result line"))
        .collect::<Result<Vec<Finding>>>()?;
    if findings.is_empty() {
        let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
        said.push_str(&String::from_utf8_lossy(&output.stderr));
        let tail: Vec<&str> = said.lines().rev().take(25).collect();
        bail!(
            "the test runner reported no checks. It said:\n{}",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(findings)
}
