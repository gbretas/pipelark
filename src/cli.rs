use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

const HELP: &str = "Pipelark — manage pipelines and run history

Usage: pipelark <command> [options]

Projects
  setup [directory]      Create a project with guided questions
  timeline --help        Inspect saved Parquet outputs offline
  retry <project> <pipeline> <directory> <batch>  Resume a confirmed Git checkpoint
  init <directory> [--empty]  Create a project with the demo or start empty
  studio <action>        Operate a running Studio (studio --help)
  dev                    Start Pipe Studio at http://127.0.0.1:7788
                         Set PIPELARK_ROLE=recovery to inspect a stopped backup without starts or sync
  local                  Start Pipe Studio in its own persistent workspace
  preview <project> <revision | --branch name>  Open a private Studio snapshot
  approvals | approve <id> | reject <id>  Review MCP proposals
  audit [limit]          Read the local audit trail
  readiness [--json]     Inspect local configuration without contacting services
  migration-gate <project> <manifest>  Check offline migration evidence
  recovery --help        Back up, verify, rehearse or restore offline state
  checkpoint <directory> <pipeline> <batch>  Inspect a batch without resuming
  maintenance [project] [on|off]  Inspect or hold new starts
  autoscale --help       Plan executor capacity
  workspace pull|push    Transfer a project snapshot (workspace --help)
  status                 Show runtime, Git revision and latest run event
  sync <branch>          Fast-forward a dedicated Git checkout

Pipelines and runs
  pipelines list         Inspect pipeline IDs and planning support
  pipelines check        Check native plans and block sources offline
  pipelines dry-run <id>  Preview execution and write risks
  pipelines inspector <id>  Analyze measured run history
  shadow <manifest> <directory>...  Compare captured partitions offline
  parity <manifest.json>  Compare exported datasets offline
  pipelines lineage <id>  Trace block and dataset dependencies
  pipelines costs <id>  Estimate costs from recorded runs
  pipelines revisions <id>  List Git changes
  pipelines snapshot <id> <block> <sha>  Read historical source
  pipelines restore <id> <block> <sha> <expected_sha>  Publish a new commit
  pipelines plan <id>    Show block order and dependencies
  pipelines show <id> <block>  Read source as JSON
  pipelines impact <id> <block>  Trace downstream dependencies
  pipelines propose <id> <block>  Push a separate review branch
  pipelines edit <id> <block>  Save JSON from stdin or publish to Git
  pipelines run <id>     Run a trusted pipeline
  runs list              Show the last 50 run events

Investigate a running Studio (read-only)
  studio runs.active     List runs in progress
  studio runs.status <id>  Show the current or latest run
  studio schedules.get <id>  Show queued, delayed and held starts

Agents
  mcp                    Start stdio MCP (use --studio for live operations)
  agent-config           Print an MCP client configuration (Code Mode by default)

Options
      --cwd <directory>  Select a project (default: current directory)
      --json             Request JSON for lists, plans, status and agent-config
  -h, --help             Show help for a command or group
  -v, --version          Print the Pipelark version

Examples
  pipelark dev --cwd ./sales-demo
  pipelark pipelines plan daily_sales
  pipelark runs list --json

Use --help with inspect, plan, run, history or serve for the original syntax.";

const PIPELINES: &str = "Usage: pipelark pipelines <command> [--cwd <directory>]

  check [--json]   Check native plans and sources without running blocks
  list [--json]    Inspect pipeline IDs and planning support
  dry-run | inspector | revisions | lineage | costs <id>  Preview, analyze or review history
  snapshot <id> <block> <sha>  Compare source
  restore <id> <block> <sha> <expected_sha>  Publish a restoration
  plan <id> [--json] Show dependencies without running blocks
  show <id> <block>  Read source and revision
  impact | propose <id> <block>  Trace dependencies or push an edit for review
  edit <id> <block>  Save original, code and revision from JSON stdin
  run <id>         Execute a trusted pipeline as a new manual run

Example: pipelark pipelines plan daily_sales --cwd ./sales-demo";

const RUNS: &str = "Usage: pipelark runs list [--cwd <directory>] [--json]

  list             Show the last 50 run events

A running event records a start, so it can outlive an interrupted run.
To inspect or stop live runs, use the running Studio:
  pipelark studio runs.active
  pipelark studio runs.status <id>
  pipelark studio runs.stop <id> --input

Example: pipelark runs list --json";

// Actions in operations.rs that only a running Studio can serve.
const STUDIO: &[&str] = &[
    "runs.active",
    "runs.history",
    "runs.status",
    "runs.start",
    "runs.stop",
    "pipelines.list",
    "pipelines.check",
    "pipelines.plan",
    "pipelines.create",
    "blocks.show",
    "blocks.propose",
    "blocks.impact",
    "maintenance.get",
    "maintenance.set",
    "blocks.edit",
    "edges.get",
    "edges.set",
    "backfills.get",
    "backfills.run",
    "backfills.stop",
    "schedules.get",
    "schedules.set",
    "connections.list",
    "connections.check",
    "alerts.get",
    "alerts.retry",
    "alerts.set",
    "ssh.list",
    "ssh.generate",
    "ssh.register",
    "git.sync",
];

fn studio_hint(words: &[&str]) -> Option<String> {
    let name = match words {
        [name, ..] if name.contains('.') => name.to_string(),
        // Spaced pipeline commands read the project directly.
        ["pipelines" | "maintenance", ..] => return None,
        [group, verb, ..] => format!("{group}.{verb}"),
        [group] => group.to_string(),
        [] => return None,
    };
    if STUDIO.contains(&name.as_str()) {
        return Some(format!(
            "'{name}' needs a running Pipe Studio. Use pipelark studio {name}\nTry pipelark studio --help for its arguments"
        ));
    }
    let group = name.split('.').next()?;
    let actions: Vec<_> = STUDIO
        .iter()
        .copied()
        .filter(|action| action.split('.').next() == Some(group))
        .collect();
    (!matches!(group, "runs" | "pipelines") && !actions.is_empty()).then(|| {
        format!(
            "'{group}' needs a running Pipe Studio. Use pipelark studio with {}\nTry pipelark studio --help for arguments",
            actions.join(", ")
        )
    })
}

pub fn parse(args: Vec<String>) -> Result<Option<Vec<String>>> {
    if args.first().is_some_and(|cmd| cmd == "agent-config")
        && args
            .iter()
            .skip(1)
            .all(|a| matches!(a.as_str(), "--http" | "--json"))
    {
        println!(
            "{:#}",
            serde_json::json!({"mcpServers":{"pipelark":{"url":"http://127.0.0.1:7788/mcp"}}})
        );
        return Ok(None);
    }
    if args.first().is_some_and(|arg| arg == "readiness") {
        match &args[1..] {
            [] => println!("{:#}", crate::readiness::report()),
            [flag] if flag == "--json" => println!("{}", crate::readiness::report()),
            [flag] if matches!(flag.as_str(), "-h" | "--help") => println!(
                "pipelark readiness [--json]\nInspect local configuration. Check blocked before proceeding."
            ),
            _ => bail!("Usage: pipelark readiness [--json]"),
        }
        return Ok(None);
    }
    let mut words = Vec::new();
    let mut cwd = None;
    let mut help = false;
    let mut empty = false;
    let mut json = false;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "-h" | "--help" => help = true,
            "-v" | "-V" | "--version" => {
                println!("pipelark {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--json" => json = true,
            "--empty" if words.first() == Some(&"init") => {
                ensure!(!empty, "Specify --empty only once");
                empty = true;
            }
            "--" => {
                words.extend(args);
                break;
            }
            _ if arg == "--cwd" || arg.starts_with("--cwd=") => {
                let dir = arg.strip_prefix("--cwd=").or_else(|| args.next());
                let dir = dir
                    .filter(|s| !s.is_empty() && !s.starts_with('-'))
                    .context("Expected a project directory after --cwd")?;
                ensure!(cwd.replace(dir).is_none(), "Specify --cwd only once");
            }
            _ if arg.starts_with('-') => bail!(
                studio_hint(&words)
                    .unwrap_or_else(|| format!("Unknown option '{arg}'. Try pipelark --help"))
            ),
            _ => words.push(arg),
        }
    }

    if let Some(hint) = studio_hint(&words) {
        bail!(hint);
    }
    let (command, params) = match words.as_slice() {
        [] | ["pipelines"] | ["runs"] => {
            let page = match words.first() {
                Some(&"pipelines") => PIPELINES,
                Some(&"runs") => RUNS,
                _ => HELP,
            };
            println!("{page}");
            return Ok(None);
        }
        [
            "pipelines",
            cmd @ ("impact" | "propose" | "show" | "edit" | "inspector" | "lineage" | "costs"
            | "dry-run" | "revisions" | "snapshot" | "restore"),
            rest @ ..,
        ] => (*cmd, rest),
        ["pipelines", "check", rest @ ..] => ("check", rest),
        ["pipelines", "list", rest @ ..] => ("inspect", rest),
        ["pipelines", "plan", rest @ ..] => ("plan", rest),
        ["pipelines", "run", rest @ ..] => ("run", rest),
        ["runs", "list", rest @ ..] => ("history", rest),
        ["pipelines", "create", ..] => bail!(
            "Create pipelines through a running Pipe Studio.\nStart it with pipelark dev, then run pipelark studio pipelines.create <id>"
        ),
        [group @ ("pipelines" | "runs"), sub, ..] => {
            bail!("Unknown command '{group} {sub}'. Try pipelark {group} --help")
        }
        ["dev", rest @ ..] => ("serve", rest),
        [cmd, rest @ ..] => (*cmd, rest),
    };
    let (argument, about, example) = details(command)?;
    let grouped = matches!(words[0], "pipelines" | "runs");
    let name = words[..words.len() - params.len()].join(" ");
    let project = !matches!(command, "local" | "init");
    let supports_json = matches!(
        command,
        "dry-run"
            | "lineage"
            | "costs"
            | "inspector"
            | "revisions"
            | "snapshot"
            | "restore"
            | "inspect"
            | "check"
            | "plan"
            | "history"
            | "status"
            | "show"
            | "edit"
            | "impact"
            | "propose"
            | "agent-config"
    );
    let positional = if project && !grouped {
        " [project]"
    } else {
        ""
    };
    let options = if command == "init" { " [--empty]" } else { "" };
    let usage = format!("Usage: pipelark {name}{positional}{argument}{options}");
    if help {
        println!("{usage}\n\n{about}");
        if project {
            println!("\n  --cwd <directory>  Select a project (default: current directory)");
        }
        if supports_json {
            println!("  --json             Print JSON");
        }
        println!("\nExample: pipelark {name}{example}");
        return Ok(None);
    }

    ensure!(
        !json || supports_json,
        "The '{name}' command does not support --json"
    );
    ensure!(
        project || cwd.is_none(),
        "The '{name}' command does not support --cwd"
    );
    if command == "maintenance" {
        let (mode, roots) = match params {
            [roots @ .., m @ ("on" | "off")] => (Some(*m), roots),
            _ => (None, params),
        };
        ensure!(roots.len() + usize::from(cwd.is_some()) <= 1, "{usage}");
        let root = cwd.or(roots.first().copied()).unwrap_or(".");
        return Ok(Some(
            [command, root]
                .into_iter()
                .chain(mode)
                .map(str::to_owned)
                .collect(),
        ));
    }
    let required = argument.split_whitespace().count();
    let mut argv = vec![command.to_owned()];
    if project && !grouped && params.len() == required + 1 {
        ensure!(cwd.is_none(), "Use either a project argument or --cwd");
    } else {
        ensure!(
            params.len() == required,
            "{usage}\nTry pipelark {name} --help"
        );
        if project {
            argv.push(cwd.unwrap_or(".").to_owned());
        }
    }
    if command == "init" {
        let dir = params[0];
        crate::studio::init(Path::new(dir), empty).with_context(|| {
            format!("Cannot create a project at '{dir}'. Choose a new directory inside an existing folder")
        })?;
        eprintln!("{}", next_steps(&std::path::absolute(dir)?, empty));
        return Ok(None);
    }
    argv.extend(params.iter().map(|s| s.to_string()));
    Ok(Some(argv))
}

pub(crate) fn next_steps(root: &Path, empty: bool) -> String {
    // Absolute and shell-quoted, so each line also works from a second terminal.
    let cwd = format!(
        "--cwd '{}'",
        root.display().to_string().replace('\'', r"'\''")
    );
    if empty {
        format!(
            "
Next steps
  1. Start Pipe Studio and keep it running:
     pipelark dev {cwd}
  2. Create a starter pipeline from a second terminal, or at http://127.0.0.1:7788:
     pipelark studio pipelines.create orders
  3. Review its block order without running it:
     pipelark pipelines plan orders {cwd}"
        )
    } else {
        format!(
            "
Next steps
  1. Review the block order without running it:
     pipelark pipelines plan daily_sales {cwd}
  2. Run the demo with fictional data:
     pipelark pipelines run daily_sales {cwd}
  3. Open the project in Pipe Studio at http://127.0.0.1:7788:
     pipelark dev {cwd}"
        )
    }
}

fn details(command: &str) -> Result<(&'static str, &'static str, &'static str)> {
    Ok(match command {
        "approvals" => ("", "List pending MCP proposals.", ""),
        "approve" => (" <id>", "Approve a single MCP request.", " PROPOSAL_ID"),
        "reject" => (" <id>", "Discard an MCP proposal.", " PROPOSAL_ID"),
        "show" => (
            " <id> <block>",
            "Read a pipeline block as JSON.",
            " daily_sales revenue",
        ),
        "maintenance" => (
            " [on|off]",
            "Hold new starts or read maintenance status.",
            " on",
        ),
        "impact" => (
            " <id> <block>",
            "Trace affected pipelines and blocks.",
            " daily_sales revenue",
        ),
        "propose" => (
            " <id> <block>",
            "Push an edit from JSON stdin to a new branch.",
            " daily_sales revenue < edit.json",
        ),
        "edit" => (
            " <id> <block>",
            "Read original, code and revision from JSON stdin. Git mode publishes to origin when PIPELARK_GIT_WRITE=1.",
            " daily_sales revenue < edit.json",
        ),
        "check" => (
            "",
            "Read local project metadata and compile native Python sources without executing them.",
            " --cwd ./sales-demo --json",
        ),
        "init" => (
            " <directory>",
            "Create a new directory with the daily_sales demo. Use --empty for a Git-ready project without pipelines.",
            " ./sales-demo",
        ),
        "local" => (
            "",
            "Start Pipe Studio in its own workspace at http://127.0.0.1:7788.",
            "",
        ),
        "serve" => (
            "",
            "Start Pipe Studio at http://127.0.0.1:7788.",
            " --cwd ./sales-demo",
        ),
        "inspect" => (
            "",
            "List pipeline IDs and planning support without running blocks.",
            " --json",
        ),
        "dry-run" => (
            " <id>",
            "Preview dependencies and write risks without running blocks.",
            " daily_sales",
        ),
        "lineage" => (" <id>", "Trace pipeline dependencies.", " daily_sales"),
        "costs" => (
            " <id>",
            "Analyze visible run costs. Set PIPELARK_HOURLY_RATE for estimates.",
            " daily_sales",
        ),
        "inspector" => (" <id>", "Analyze terminal run history.", " daily_sales"),
        "revisions" => (
            " <id>",
            "List Git revisions touching this pipeline.",
            " daily_sales",
        ),
        "snapshot" => (
            " <id> <block> <sha>",
            "Compare historical block source.",
            " daily_sales revenue SHA",
        ),
        "restore" => (
            " <id> <block> <sha> <expected_sha>",
            "Publish a reviewed past version as a new commit.",
            " daily_sales revenue OLD CURRENT",
        ),
        "plan" => (
            " <id>",
            "Show ordered blocks and dependencies without executing them.",
            " daily_sales",
        ),
        "run" => (
            " <id>",
            "Execute trusted blocks. They can write to external systems.
This starts a new manual run. It never retries or releases a queued or held minute.
After a failure, check the destination for partial writes before running again.
Set PIPELARK_SCHEDULE_FILE to the same path as Studio to refuse busy or held pipelines.",
            " daily_sales",
        ),
        "history" => (
            "",
            "Show the last 50 run events, including starts and outcomes.
A running event records a start. Check pipelark studio runs.active for live runs.",
            " --json",
        ),
        "status" => (
            "",
            "Show runtime, Git revision and latest run event.",
            " --json",
        ),
        "sync" => (
            " <branch>",
            "Fetch and fast-forward a clean, dedicated checkout.",
            " main",
        ),
        "mcp" => (
            "",
            "Start MCP Code Mode on stdio. Use mcp --studio to connect to running Pipe Studio.",
            " --cwd ./sales-demo",
        ),
        "agent-config" => (
            "",
            "Print the Pipe Studio Code Mode URL by default. Pass a project for stdio.",
            " --json",
        ),
        _ => bail!("Unknown command '{command}'. Try pipelark --help"),
    })
}
