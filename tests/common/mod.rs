//! Scratch copies of the test apps, and the binary under test.
#![allow(dead_code)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn pruv(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_pruv")).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

pub fn here(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// An app in a temporary folder that is removed afterwards.
pub struct Scratch(pub PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let (process, n) = (std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(format!("pruv-test-{process}-{n}-{}", name.replace('/', "-")));
        let _ = std::fs::remove_dir_all(&dir);
        Scratch(dir)
    }

    pub fn copy_of(app: &str, name: &str) -> Scratch {
        let scratch = Scratch::new(name);
        for file in
            walkdir::WalkDir::new(here(app)).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file())
        {
            scratch.write(
                file.path().strip_prefix(here(app)).unwrap().to_str().unwrap(),
                &std::fs::read_to_string(file.path()).unwrap(),
            );
        }
        scratch
    }

    pub fn write(&self, file: &str, text: &str) {
        let to = self.0.join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    }

    pub fn replace(&self, file: &str, from: &str, to: &str) {
        let text = std::fs::read_to_string(self.0.join(file)).unwrap();
        assert!(text.contains(from), "{file} has no {from}");
        self.write(file, &text.replacen(from, to, 1));
    }

    pub fn scan(&self) -> Value {
        serde_json::from_str(&pruv(&["scan", self.0.to_str().unwrap(), "-o", "-"])).unwrap()
    }
}
