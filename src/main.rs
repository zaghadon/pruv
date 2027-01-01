mod emit;
mod laws;
mod model;
mod plan;
mod report;
mod run;
mod scan;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use model::{Actors, BINDING_VERSION, Binding, Stack};
use plan::{Cast, Plan};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Checks that a web app keeps the laws apps like it should keep.
///
/// pruv reads a Next.js or Laravel app, writes down the facts each law needs
/// (the binding), turns law and binding into tests in the app's own test
/// runner, runs them, and reports what held, what broke and what it could not
/// check.
#[derive(Parser)]
#[command(version, about, verbatim_doc_comment)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the laws, or show one in full.
    Laws { id: Option<String> },
    /// Read an app's source and write its binding.
    Scan {
        /// The app's root folder.
        #[arg(default_value = ".")]
        app: PathBuf,
        /// Where to write the binding. `-` prints it.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Overwrite an existing binding, including edits made to it.
        #[arg(long)]
        force: bool,
    },
    /// Write the tests without running them.
    Compile {
        #[command(flatten)]
        input: Input,
    },
    /// Write the tests, run them and report.
    ///
    /// Exit codes: 0 every check held, 1 a law is violated, 3 nothing is
    /// violated but some check was inconclusive, 2 pruv could not run.
    Check {
        #[command(flatten)]
        input: Input,
        /// Where a Next.js app is running. Laravel apps are checked in-process.
        #[arg(long)]
        base_url: Option<String>,
        /// Allow a base URL that is not on this machine. The checks write data.
        #[arg(long)]
        allow_remote: bool,
        /// Where to write the full report.
        #[arg(long)]
        report: Option<PathBuf>,
        /// Show held checks and places where a law does not apply.
        #[arg(short, long)]
        verbose: bool,
    },
}

#[derive(Args)]
struct Input {
    /// The app's root folder.
    #[arg(default_value = ".")]
    app: PathBuf,
    /// The binding. Default: pruv.json in the app, written by a scan if missing.
    #[arg(long)]
    binding: Option<PathBuf>,
    /// Test users. Default: pruv.actors.json in the app.
    #[arg(long)]
    actors: Option<PathBuf>,
}

fn main() -> ExitCode {
    match dispatch(Cli::parse().command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("pruv: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn dispatch(command: Command) -> Result<ExitCode> {
    match command {
        Command::Laws { id } => show_laws(id)?,
        Command::Scan { app, out, force } => {
            let root = open(&app)?;
            let binding = scan::scan(&root)?;
            let text = serde_json::to_string_pretty(&binding)? + "\n";
            if out.as_deref() == Some(Path::new("-")) {
                print!("{text}");
                return Ok(ExitCode::SUCCESS);
            }
            let path = out.unwrap_or(root.join("pruv.json"));
            if path.exists() && !force {
                bail!(
                    "{} exists and may hold your edits. Pass --force to overwrite it, or `-o -` to print the new scan",
                    path.display()
                );
            }
            std::fs::write(&path, text)?;
            summarize(&binding, &path);
        }
        Command::Compile { input } => {
            let work = prepare(&input, true)?;
            for file in emit::emit(&work.root, &work.binding, &work.laws, &work.plan)? {
                println!("{}", file.display());
            }
            let open: Vec<_> = work.plan.gaps.iter().filter(|g| g.outcome != plan::GapKind::NotApplicable).collect();
            println!("{} checks", work.plan.checks.len());
            for gap in open {
                println!("not checked: {} {} {}: {}", gap.law, gap.check, gap.route, gap.why);
            }
        }
        Command::Check { input, base_url, allow_remote, report, verbose } => {
            let has_server = base_url.is_some();
            let work = prepare(&input, has_server)?;
            if work.plan.checks.is_empty() {
                bail!("no law could be turned into a check. Look at `questions` in {}", work.binding_path.display());
            }
            if work.binding.stack == Stack::LaravelEloquent && has_server {
                bail!("Laravel apps are checked in-process. Drop --base-url");
            }
            emit::emit(&work.root, &work.binding, &work.laws, &work.plan)?;
            let options =
                run::Options { base_url: base_url.clone(), allow_remote, actors: work.actors_path.canonicalize()? };
            let findings = run::run(&work.root, work.binding.stack, &options)?;
            let current = scan::scan(&work.root)?;
            let result =
                report::build(&work.root, &work.binding, &current, &work.laws, &work.plan, &findings, base_url)?;
            let path = report.unwrap_or(work.root.join("pruv-report.json"));
            std::fs::write(&path, serde_json::to_string_pretty(&result)? + "\n")?;
            report::print(&result, verbose);
            println!("Report: {}", path.display());
            return Ok(ExitCode::from(match (result.totals.violated, result.totals.inconclusive) {
                (0, 0) => 0,
                (0, _) => 3,
                _ => 1,
            }));
        }
    }
    Ok(ExitCode::SUCCESS)
}

struct Work {
    root: PathBuf,
    binding: Binding,
    binding_path: PathBuf,
    actors_path: PathBuf,
    laws: Vec<laws::Law>,
    plan: Plan,
}

fn prepare(input: &Input, has_server: bool) -> Result<Work> {
    let root = open(&input.app)?;
    let binding_path = input.binding.clone().unwrap_or(root.join("pruv.json"));
    let binding: Binding = if binding_path.exists() {
        let text = std::fs::read_to_string(&binding_path)?;
        serde_json::from_str(&text).with_context(|| format!("{} is not a valid binding", binding_path.display()))?
    } else {
        let binding = scan::scan(&root)?;
        std::fs::write(&binding_path, serde_json::to_string_pretty(&binding)? + "\n")?;
        summarize(&binding, &binding_path);
        binding
    };
    if binding.version != BINDING_VERSION {
        bail!("{} has version {}, this pruv reads version {BINDING_VERSION}", binding_path.display(), binding.version);
    }
    let kinds = match binding.users_are_tenants() {
        true => "Each user of this app is their own tenant, so it needs at least two users without a privileged role",
        false => "It needs at least one user in each of two tenants",
    };
    let actors_path = input.actors.clone().unwrap_or(root.join("pruv.actors.json"));
    let text = std::fs::read_to_string(&actors_path).with_context(|| {
        format!(
            "cannot read the test users at {}. {kinds}:\n{{\"actors\": [{{\"alias\": \"a_admin\", \"tenant\": \"a\", \"role\": \"admin\", \"identifier\": \"...\", \"password\": \"...\"}}, ...]}}\nUse test accounts only",
            actors_path.display()
        )
    })?;
    let actors: Actors =
        serde_json::from_str(&text).with_context(|| format!("{} is not a valid actors file", actors_path.display()))?;
    let cast = Cast::choose(&binding, &actors).map_err(anyhow::Error::msg)?;
    // PHPUnit runs in one process, so a Laravel test cannot send requests in parallel.
    let plan = plan::plan(&binding, &cast, has_server && binding.stack == Stack::NextjsPrisma);
    Ok(Work { root, binding, binding_path, actors_path, laws: laws::load()?, plan })
}

fn open(app: &Path) -> Result<PathBuf> {
    app.canonicalize().with_context(|| format!("no such folder: {}", app.display()))
}

fn summarize(binding: &Binding, path: &Path) {
    println!("Wrote {}", path.display());
    match &binding.tenant {
        Some(t) if binding.users_are_tenants() => {
            println!("  tenant     each {} is their own, by `{}` ({})", t.model, t.key, t.why)
        }
        Some(t) => println!("  tenant     {} by `{}` ({})", t.model, t.key, t.why),
        None => println!("  tenant     not found"),
    }
    println!("  resources  {}", binding.resources.len());
    println!(
        "  routes     {}, {} of them signed in",
        binding.routes.len(),
        binding.routes.iter().filter(|r| r.signed_in).count()
    );
    if !binding.not_read.is_empty() {
        println!(
            "  not read   {} more way{} in, see `not_read`",
            binding.not_read.len(),
            if binding.not_read.len() == 1 { "" } else { "s" }
        );
    }
    for question in &binding.questions {
        println!("  to confirm {question}");
    }
}

fn show_laws(id: Option<String>) -> Result<()> {
    let laws = laws::load()?;
    let Some(id) = id else {
        for law in &laws {
            println!("{:<22} v{}  {}\n{:<27}{}", law.id, law.version, law.title, "", law.statement);
        }
        return Ok(());
    };
    let law = laws.iter().find(|l| l.id.eq_ignore_ascii_case(&id)).with_context(|| format!("no law called {id}"))?;
    print!("{}", serde_yaml_ng::to_string(law)?);
    Ok(())
}
