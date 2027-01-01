//! Reads an application's source and writes down what the laws need to know.

mod facts;
mod infer;
mod laravel;
pub mod names;
mod next;
mod syntax;

use crate::model::{Binding, Stack};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const SKIP: [&str; 14] = [
    "node_modules",
    "vendor",
    ".git",
    ".next",
    "dist",
    "build",
    "coverage",
    "storage",
    "generated",
    "public",
    "tests",
    "test",
    "__tests__",
    "pruv",
];

/// Reads the source and infers everything.
pub fn scan(root: &Path) -> Result<Binding> {
    read(root, None)
}

/// Reads the source again for a proof. What the binding says about tenants,
/// owners and final states stands. What the code does to keep them is read anew.
pub fn evidence(root: &Path, intent: &Binding) -> Result<Binding> {
    read(root, Some(intent))
}

fn read(root: &Path, intent: Option<&Binding>) -> Result<Binding> {
    let files = source_files(root);
    let (stack, facts) = if laravel::detect(root) {
        (Stack::LaravelEloquent, laravel::scan(root, &files)?)
    } else if next::detect(root) {
        (Stack::NextjsPrisma, next::scan(root, &files)?)
    } else {
        bail!(
            "{} is neither a Next.js nor a Laravel app (no \"next\" in package.json, no artisan file)",
            root.display()
        );
    };
    Ok(infer::bind(stack, facts, intent))
}

/// Every source file the scan looks at, in a stable order.
pub fn source_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0 || !(e.file_type().is_dir() && (SKIP.contains(&name.as_ref()) || name.starts_with('.')))
        })
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let known = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| ["ts", "tsx", "js", "jsx", "mjs", "mts", "php", "prisma"].contains(&e));
            known && !name.ends_with(".d.ts") && !name.contains(".test.") && !name.contains(".spec.")
        })
        .collect();
    files.sort();
    files
}
