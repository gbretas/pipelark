"""Inspect Parquet outputs held by a stopped checkpoint batch, offline."""

import argparse

# The CLI prepends native.py under python -c, which supplies the checkpoint helpers,
# json, math, os, sys and Path.

TIMELINE_ROWS = 50
TIMELINE_TEXT = 200


class TimelineParser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally echoes paths, block names and unknown arguments.
        raise ValueError("Check the arguments with pipelark timeline --help")


def timeline_snapshot(directory, pipeline, batch):
    """Return the verified state and open output files, without keeping the batch locked."""
    import fcntl
    import re
    import stat

    if not Path(directory).is_absolute() or any(not name or "/" in name for name in (pipeline, batch)):
        raise ValueError("Expected an absolute checkpoint directory, a pipeline and a batch")
    folder = Path(directory) / f"{pipeline}.{batch}"
    # A starting worker locks the batch before it writes state.json. Do not compete for that lock.
    (folder / "state.json").lstat()
    fd = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        checkpoint_private(os.fstat(fd))
        try:
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            raise ValueError("A worker holds this batch. Wait for it to stop") from None
        state = load_checkpoint(folder / "state.json", (1, 2))
        files = []
        for name in os.listdir(fd):
            if re.fullmatch(r"output-\d+\.parquet", name):
                file = open(name, "rb", opener=lambda path, mode: os.open(path, mode | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd))
                info = os.fstat(file.fileno())
                checkpoint_private(info)
                if not stat.S_ISREG(info.st_mode):
                    raise ValueError("Expected regular checkpoint output files")
                files.append(file)
        # The worker replaces or unlinks outputs and never rewrites them, so these stay readable.
        return state, files
    finally:
        os.close(fd)


def timeline_frame(files, expected):
    from hashlib import file_digest

    # state.json records no file name. The digest finds the file and skips unrecorded ones.
    for file in files:
        if os.fstat(file.fileno()).st_size != expected["bytes"]:
            continue
        file.seek(0)
        if file_digest(file, "sha256").hexdigest() != expected["sha256"]:
            continue
        try:
            import pyarrow
            from pyarrow.parquet import ParquetFile
        except ImportError:
            pyarrow = None
        # PyArrow before 14.0.1 can unpickle extension types while it opens a file.
        if pyarrow is None or int(pyarrow.__version__.split(".")[0]) < 15:
            raise ValueError("Install PyArrow 15 or later in PIPELARK_PYTHON")
        file.seek(0)
        return ParquetFile(file, buffer_size=64 * 1024)
    return None


def timeline_cell(value):
    if value is None or type(value) in (bool, int):
        return value
    if type(value) is float:
        return value if math.isfinite(value) else str(value)
    if type(value) is bytes:
        return f"<{len(value)} bytes>"
    text = str(value)
    return text if len(text) <= TIMELINE_TEXT else text[:TIMELINE_TEXT] + "…"


def timeline_rows(frame, columns, limit):
    rows = []
    for batch in frame.iter_batches(batch_size=limit, columns=columns, use_threads=False):
        # PyArrow also reads "a.b" when "a" is requested. Return only the selected names.
        values = [batch.column(name).to_pylist() for name in columns]
        rows += [dict(zip(columns, map(timeline_cell, row))) for row in zip(*values)]
        if len(rows) >= limit:
            break
    return rows[:limit]


def timeline_report(argv):
    parser = TimelineParser(prog="pipelark timeline", description=__doc__, allow_abbrev=False)
    parser.add_argument("directory", help="absolute checkpoint directory")
    parser.add_argument("pipeline")
    parser.add_argument("batch")
    parser.add_argument("--step", metavar="BLOCK", help="show the columns of one saved output")
    parser.add_argument("--column", action="append", metavar="NAME",
                        help="print values of this column, repeat for each one")
    parser.add_argument("--rows", type=int, choices=range(1, TIMELINE_ROWS + 1), metavar="N",
                        help=f"rows to print with --column, 1 to {TIMELINE_ROWS} (default: 5)")
    args = parser.parse_args(argv)
    columns = args.column or []
    if (columns and args.step is None) or (args.rows and not columns) or len(set(columns)) != len(columns):
        parser.error("")

    state, files = timeline_snapshot(args.directory, args.pipeline, args.batch)
    frames = state.get("frames", {})
    if args.step is None:
        steps = []
        for key, expected in frames.items():
            step = dict(block=key, bytes=expected["bytes"], available=False)
            if frame := timeline_frame(files, expected):
                step.update(available=True, rows=frame.metadata.num_rows, columns=len(frame.schema_arrow))
            steps.append(step)
        return dict(status="ok", partition=state["partition"], completed=state["completed"],
                    total=state.get("total"), pending=state["pending"], steps=steps,
                    other_outputs=len(state["cache"]))

    if args.step not in frames:
        raise ValueError("The batch holds no Parquet output for this step")
    frame = timeline_frame(files, frames[args.step])
    if frame is None:
        raise ValueError("The saved output is missing or damaged")
    schema = frame.schema_arrow
    report = dict(status="ok", partition=state["partition"], block=args.step, rows=frame.metadata.num_rows)
    if not columns:
        return dict(report, columns=[dict(name=field.name, type=str(field.type)) for field in schema])
    if any(schema.names.count(name) != 1 for name in columns):
        raise ValueError("Select column names listed by --step")
    try:
        preview = timeline_rows(frame, columns, args.rows or 5)
    except Exception:
        # Conversion errors can quote a cell.
        raise ValueError("Cannot read the selected columns") from None
    return dict(report, preview=preview)


def timeline(*argv):
    try:
        report = timeline_report(argv)
    except OSError as error:
        report = dict(status="error", error=error.strerror or "Cannot read the checkpoint")
    except Exception as error:
        # Library messages and tracebacks can contain data. Print only our own text.
        report = dict(status="error", error=str(error) if type(error) is ValueError else "Invalid checkpoint")
    print(json.dumps(report, allow_nan=False))
    if report["status"] == "error":
        sys.exit(2)
