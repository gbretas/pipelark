mod gateway;
mod inventory;
mod plan;
mod runs;
mod source;

use anyhow::{Context, Result, bail, ensure};
use std::process::Stdio;
use std::{
    env,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

#[derive(Clone)]
struct Project {
    root: PathBuf,
    python: String,
    sync: source::SyncState,
}

fn partition() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("pipelark_{}_{nanos}", std::process::id())
}

enum BlockEvent {
    Attempt(u64),
    Completed,
}

impl Project {
    fn python(&self) -> Command {
        let mut cmd = Command::new(&self.python);
        cmd.kill_on_drop(true).arg("-u");
        cmd
    }

    async fn execute(
        &self,
        id: &str,
        blocks: Vec<plan::Block>,
        partition: &str,
        overrides: serde_json::Map<String, serde_json::Value>,
        mut progress: impl FnMut(&str, BlockEvent),
    ) -> Result<()> {
        eprintln!("Running {id} in {partition}");
        let native = match env::var("PIPELARK_RUNTIME").as_deref() {
            Ok("native") => true,
            Ok("mage") | Err(env::VarError::NotPresent) => false,
            _ => bail!("PIPELARK_RUNTIME must be native or mage"),
        };
        let inputs: Vec<_> = blocks
            .iter()
            .map(|b| (&b.uuid, &b.upstream_blocks))
            .collect();
        let payload = if native {
            let (defaults, specs) = plan::native_parameters(&self.root, id, &blocks)?;
            serde_json::to_string(&(overrides, inputs, defaults, specs))?
        } else {
            serde_json::to_string(&(overrides, inputs))?
        };
        let mut worker = self
            .python()
            .args([
                "-c",
                if native {
                    concat!(
                        include_str!("../secret_files.py"),
                        "\n",
                        include_str!("../native.py")
                    )
                } else {
                    concat!(
                        include_str!("../secret_files.py"),
                        "\n",
                        include_str!("../worker.py")
                    )
                },
            ])
            .env_remove("PIPELARK_INTERNAL_TOKEN")
            .env_remove("DEFAULT_OWNER_PASSWORD")
            .arg(&self.root)
            .args([id, partition])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Could not start Python. Set PIPELARK_PYTHON to your project interpreter")?;
        let mut input = worker.stdin.take().context("Missing worker stdin")?;
        input.write_all(payload.as_bytes()).await?;
        input.write_all(b"\n").await?;
        let mut replies =
            BufReader::new(worker.stdout.take().context("Missing worker stdout")?).lines();
        ensure!(
            replies.next_line().await?.as_deref() == Some("ready"),
            "Python worker initialization failed. See terminal for details."
        );
        for block in blocks {
            let command = format!("{}\n", serde_json::to_string(&block.uuid)?);
            input.write_all(command.as_bytes()).await?;
            let wait_for_block = async {
                loop {
                    let event = replies.next_line().await?.with_context(|| {
                        format!("Block {} failed. See terminal for details.", block.uuid)
                    })?;
                    if event == "done" {
                        progress(&block.uuid, BlockEvent::Completed);
                        return Ok::<(), anyhow::Error>(());
                    }
                    progress(
                        &block.uuid,
                        BlockEvent::Attempt(event.parse().context("Invalid worker event")?),
                    );
                }
            };
            if let Some(seconds) = block.timeout.filter(|s| *s > 0) {
                tokio::time::timeout(
                    std::time::Duration::from_secs(seconds.into()),
                    wait_for_block,
                )
                .await
                .with_context(|| format!("Block {} timed out after {seconds}s", block.uuid))??;
            } else {
                wait_for_block.await?;
            }
        }
        drop(input);
        ensure!(worker.wait().await?.success(), "Worker shutdown failed");
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let usage = "Usage: pipelark inspect PROJECT | pipelark serve PROJECT | pipelark sync PROJECT BRANCH | pipelark <plan|run> PROJECT PIPELINE";
    if matches!(args.as_slice(),[cmd] if cmd=="--help" || cmd=="-h") {
        println!("{usage}");
        return Ok(());
    }
    if let [cmd, root] = args.as_slice()
        && cmd == "inspect"
    {
        return inventory::inspect(std::path::Path::new(root));
    }
    let root = PathBuf::from(args.get(1).context(usage)?).canonicalize()?;
    ensure!(
        root.join("metadata.yaml").is_file() && root.join("pipelines").is_dir(),
        "Expected an existing Mage project"
    );
    let project = Project {
        root,
        sync: Default::default(),
        python: env::var("PIPELARK_PYTHON").unwrap_or_else(|_| "python3".into()),
    };
    match args.as_slice() {
        [cmd, _] if cmd == "serve" => {
            if let Ok(branch) = env::var("PIPELARK_GIT_BRANCH") {
                let seconds = env::var("PIPELARK_SYNC_SECONDS")
                    .unwrap_or_else(|_| "60".into())
                    .parse()?;
                ensure!(seconds >= 10, "Use a sync interval of at least 10 seconds");
                tokio::spawn(source::watch(project.clone(), branch, seconds));
            }
            gateway::serve(project).await
        }
        [cmd, _, branch] if cmd == "sync" => {
            println!("{}", source::sync(&project.root, branch).await?);
            Ok(())
        }
        [cmd, _, id] if cmd == "run" || cmd == "plan" => {
            let revision = project.revision().await?;
            if let Some(sha) = &revision.sha {
                eprintln!("Revision {sha}");
            }
            let project = &revision.project;
            let blocks = plan::load(&project.root, id)?;
            if cmd == "plan" {
                for b in blocks {
                    println!("{} <- {}", b.uuid, b.upstream_blocks.join(", "));
                }
                return Ok(());
            }
            project
                .execute(
                    id,
                    blocks,
                    &partition(),
                    Default::default(),
                    |b, event| match event {
                        BlockEvent::Attempt(attempt) => {
                            eprintln!("Running {b} · attempt {attempt}")
                        }
                        BlockEvent::Completed => eprintln!("Completed {b}"),
                    },
                )
                .await
        }
        _ => bail!(usage),
    }
}
