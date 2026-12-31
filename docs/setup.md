# Set up a new project

`pipelark setup` creates a project and prints the next commands with its full
path. It works offline, does not start Studio and does not run any blocks.

```sh
pipelark setup
```

1. Enter a directory that does not exist yet, or press Enter for
   `my-pipelines`. Its parent folder must already exist.
2. Choose `demo` for the `daily_sales` pipeline with fictional data, or
   `empty` for a project without pipelines.
3. If a **Before you run blocks** note appears, follow it first. Then copy the
   commands under **Next steps**.

To leave before the project is created, press Ctrl+C.

## Skip the questions

Pass the answers as arguments. Setup asks only for what is missing.

```sh
pipelark setup ./sales-demo --demo
pipelark setup ./my-pipelines --empty
```

Scripts and other sessions without a terminal must pass both the directory and
the type. Otherwise the command fails without creating anything. All messages
except `--help` go to stderr.

## What setup checks

| Check | Result |
| --- | --- |
| Directory | An existing file, folder or symbolic link is refused and left unchanged. |
| Python | Starts `PIPELARK_PYTHON`, or `python3` if unset, to read its version. If it is not 3.11, setup suggests how to select a 3.11 interpreter. The project is created either way. |
| Git | Prints the commands for a first commit of an empty project. If the directory is inside another repository, it says so instead. |

Setup does not install anything, check the packages your blocks import, change
your shell settings or run Git. Review the files before committing. The demo
has no `.gitignore`, so add one before you put it in Git.

## Setup or init

Both commands create the same files. Use [`pipelark init`](cli.md#start-an-empty-project)
when you already know what you want and do not need the Python and Git checks.
Without `--empty`, `init` creates the demo. `setup` asks.

To open an existing project, skip both and run `pipelark dev --cwd ./project`.
