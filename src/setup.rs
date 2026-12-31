use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const HELP: &str = "Usage: pipelark setup [directory] [--demo | --empty]

Create a project in a new directory and print the next commands for this machine.
Asks for anything you leave out. Without a terminal, pass both the directory and the type.
Works offline, never changes an existing path and does not start Studio or run blocks.

  --demo   Include the daily_sales pipeline with fictional data
  --empty  Start without pipelines, ready for Git

Example: pipelark setup ./sales-demo --demo";

pub fn run(args: &[String]) -> Result<()> {
    let mut dir = None;
    let mut empty = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--demo" | "--empty" => ensure!(
                empty.replace(arg == "--empty").is_none(),
                "Specify --demo or --empty only once"
            ),
            _ if arg.starts_with('-') => {
                bail!("Unknown option '{arg}'. Try pipelark setup --help")
            }
            _ => ensure!(dir.replace(arg).is_none(), "Specify only one directory"),
        }
    }
    ensure!(
        (dir.is_some() && empty.is_some())
            || (io::stdin().is_terminal() && io::stderr().is_terminal()),
        "Without a terminal, pass a directory and either --demo or --empty"
    );

    let root = match dir {
        Some(dir) => available(Path::new(dir))?,
        None => loop {
            match available(&expand_home(ask("Project directory", "my-pipelines")?)) {
                Ok(root) => break root,
                Err(e) => eprintln!("{e}"),
            }
        },
    };
    let empty = match empty {
        Some(empty) => empty,
        None => loop {
            match ask("Start with demo or empty", "demo")?.as_str() {
                "demo" => break false,
                "empty" => break true,
                _ => eprintln!("Type demo or empty"),
            }
        },
    };

    crate::studio::init(&root, empty)
        .with_context(|| format!("Cannot create a project at '{}'", root.display()))?;
    if let Some(note) = python_note() {
        eprintln!("\nBefore you run blocks\n{note}");
    }
    eprintln!("{}", crate::cli::next_steps(&root, empty));
    if let Some(note) = git_note(&root, empty) {
        eprintln!("\nGit\n{note}");
    }
    Ok(())
}

fn ask(question: &str, default: &str) -> Result<String> {
    eprint!("{question} [{default}]: ");
    let mut answer = String::new();
    ensure!(
        io::stdin().read_line(&mut answer)? > 0,
        "Setup cancelled. Nothing was created."
    );
    let answer = answer.trim();
    Ok(if answer.is_empty() { default } else { answer }.to_owned())
}

// The shell expands ~ in arguments, but not in typed answers.
fn expand_home(answer: String) -> PathBuf {
    match (answer.strip_prefix("~/"), env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => answer.into(),
    }
}

// Early feedback only. studio::init checks again and refuses an existing path.
fn available(dir: &Path) -> Result<PathBuf> {
    // Collecting components drops a trailing slash, which would follow a symlink.
    let root: PathBuf = std::path::absolute(dir)?.components().collect();
    ensure!(
        !root.is_symlink() && !root.try_exists()?,
        "'{}' already exists. Choose a new directory.",
        root.display()
    );
    ensure!(
        root.parent().is_some_and(Path::is_dir),
        "The parent folder of '{}' does not exist. Create it first or choose another directory.",
        root.display()
    );
    Ok(root)
}

fn python_version(python: &str) -> Option<String> {
    let output = Command::new(python)
        .args([
            "-I",
            "-S",
            "-c",
            "import sys; print('%d.%d' % sys.version_info[:2])",
        ])
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn python_note() -> Option<String> {
    let python = env::var("PIPELARK_PYTHON").unwrap_or_else(|_| "python3".into());
    let found = match python_version(&python) {
        Some(version) if version == "3.11" => return None,
        Some(version) => format!("'{python}' is Python {version}"),
        None => format!("'{python}' did not start"),
    };
    let fix = if python_version("python3.11").as_deref() == Some("3.11") {
        "Select the Python 3.11 on your PATH:\n     export PIPELARK_PYTHON=python3.11"
    } else {
        "Install Python 3.11, then select it:\n     export PIPELARK_PYTHON=/path/to/python3.11"
    };
    Some(format!(
        "  Pipelark expects Python 3.11 for blocks, but {found}.\n  {fix}"
    ))
}

fn git_note(root: &Path, empty: bool) -> Option<String> {
    if let Some(repo) = root.ancestors().skip(1).find(|p| p.join(".git").exists()) {
        return Some(format!(
            "  This project is inside the repository at '{}'.\n  pipelark preview needs a project at the root of its own repository.",
            repo.display()
        ));
    }
    // The demo has no .gitignore, so only the empty project is ready to commit.
    empty.then(|| {
        let git = format!(
            "git -C '{}'",
            root.display().to_string().replace('\'', r"'\''")
        );
        format!(
            "  Save the empty project before adding pipelines:
     {git} init -b main
     {git} add .
     {git} commit -m 'chore: initialize empty pipeline project'"
        )
    })
}
