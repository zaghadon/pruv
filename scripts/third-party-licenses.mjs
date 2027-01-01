#!/usr/bin/env node
// Prints the licence texts of everything linked into the binary for one target.
//
//   node scripts/third-party-licenses.mjs aarch64-apple-darwin
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const target = process.argv[2];
if (!target) throw new Error("name a target, such as aarch64-apple-darwin");
const meta = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", target], { maxBuffer: 1 << 28 }));
const packages = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));

// Build scripts and procedural macros run while compiling and are not in the binary.
const linked = new Set();
const visit = (id) => {
  if (linked.has(id) || packages.get(id).targets.some((t) => t.kind.includes("proc-macro"))) return;
  linked.add(id);
  for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((k) => k.kind === null)) visit(dep.pkg);
};
visit(meta.resolve.root);
linked.delete(meta.resolve.root);

// Texts that are not in the package itself, copied from each project's repository.
const kept = (name) => join(dirname(fileURLToPath(import.meta.url)), "licenses", `${name}.txt`);
const shipped = (dir) =>
  readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((f) => f.isFile() && /^(un)?licen[cs]e|^copying|^notice/i.test(f.name))
    .map((f) => join(f.parentPath, f.name))
    .sort();

console.log("pruv is licensed under Apache-2.0 (see LICENSE). Its binary also contains the software below.");
const print = (name, license, repository, authors, files) => {
  const texts = files.filter((f) => existsSync(f)).map((f) => readFileSync(f, "utf8").trim()).filter(Boolean);
  if (!texts.length) throw new Error(`${name} (${license}) has no licence text. Add one to scripts/licenses/`);
  console.log(`\n${"=".repeat(78)}\n${name}\n${license}\n${repository}`);
  if (authors.length) console.log(`Authors: ${authors.join(", ")}`);
  for (const text of texts) console.log(`\n${"-".repeat(78)}\n${text}`);
};
print("Rust standard library", "MIT OR Apache-2.0", "https://github.com/rust-lang/rust", [], [kept("rust-std")]);
if (target.endsWith("-musl")) print("musl libc", "MIT", "https://musl.libc.org", [], [kept("musl")]);
for (const p of [...linked].map((id) => packages.get(id)).sort((a, b) => a.name.localeCompare(b.name))) {
  const own = shipped(dirname(p.manifest_path));
  const files = own.length || !existsSync(kept(p.name)) ? own : [kept(p.name)];
  print(`${p.name} ${p.version}`, p.license, p.repository ?? "", p.authors, files);
}
