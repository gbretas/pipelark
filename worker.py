"""Run an ordered stream of Mage blocks in the project's Python environment."""

from collections import Counter
import json
import os
import sys


def main(project, pipeline_uuid, partition):
    # Keep the control stream separate from user logs, including native writes.
    replies = os.fdopen(os.dup(1), "w", encoding="utf-8")
    os.dup2(2, 1)
    commands = os.fdopen(os.dup(0), "r", encoding="utf-8")
    with open(os.devnull, "r") as empty:
        os.dup2(empty.fileno(), 0)

    if not partition:
        raise SystemExit("PARTITION must not be empty")
    try:
        variables = json.loads(os.environ.pop("PIPELARK_VARIABLES", "{}"))
    except json.JSONDecodeError as error:
        raise SystemExit(f"Invalid PIPELARK_VARIABLES: {error}") from None
    if not isinstance(variables, dict):
        raise SystemExit("PIPELARK_VARIABLES must be a JSON object")

    overrides, inputs = json.loads(commands.readline())
    if not isinstance(overrides, dict):
        raise SystemExit("Run variables must be a JSON object")
    variables.update(overrides)

    project = os.path.abspath(project)
    os.chdir(project)
    sys.path.insert(0, project)
    from mage_ai.settings.repo import set_repo_path

    # Mage adds the parent for project-qualified imports before loading the DB.
    set_repo_path(project)
    from mage_ai.data_preparation.models.pipeline import Pipeline
    from mage_ai.data_preparation.shared.retry import RetryConfig
    from mage_ai.shared.retry import retry
    from mage_ai.data_preparation.variable_manager import get_global_variables
    from mage_ai.orchestration.db import db_connection

    db_connection.start_session()
    try:
        pipeline = Pipeline.get(pipeline_uuid, repo_path=project)
        remaining = Counter()
        for uuid, parents in inputs:
            block = pipeline.get_block(uuid)
            if block is None or block.uuid != uuid or block.upstream_block_uuids != parents:
                raise SystemExit(f"Input order or block changed for {uuid!r}. Reload the pipeline.")
            remaining.update(parents)

        defaults = get_global_variables(
            pipeline_uuid,
            pipeline=pipeline,
            repo_path=project,
            variables_dir=pipeline.variables_dir,
        )
        run_vars = {**defaults, **variables, "execution_partition": partition}
        if pipeline.run_pipeline_in_one_process:
            run_vars.setdefault("context", {})
        cache = {} if pipeline.cache_block_output_in_memory else None
        print("ready", file=replies, flush=True)
        for command in commands:
            block_uuid = json.loads(command)
            block = pipeline.get_block(block_uuid)
            if block is None:
                raise SystemExit(
                    f"Block {block_uuid!r} not found in pipeline {pipeline_uuid!r}"
                )

            policy = RetryConfig.load(config={
                **(pipeline.repo_config.retry_config or {}),
                **(block.retry_config or {}),
            })
            metadata = {"attempts": 0}

            @retry(**policy.to_dict(), retry_metadata=metadata)
            def execute():
                print(metadata["attempts"], file=replies, flush=True)
                block_vars = {**run_vars, "retry": metadata}
                result = block.execute_sync(
                    global_vars=block_vars,
                    execution_partition=partition,
                    block_run_outputs_cache=cache,
                    store_variables=cache is None,
                    run_all_blocks=True,
                    update_status=False,
                )
                if block.test_functions:
                    block.run_tests(
                        global_vars=block_vars,
                        execution_partition=partition,
                        outputs=result["output"] if cache is not None else None,
                        update_tests=False,
                    )
                return result

            result = execute()
            if cache is None:
                block.aggregate_summary_info(execution_partition=partition)
            else:
                if remaining[block_uuid]:
                    cache[block_uuid] = result.get("output", [])
                for parent in block.upstream_block_uuids:
                    remaining[parent] -= 1
                    if not remaining[parent]:
                        cache.pop(parent, None)
            del result
            print("done", file=replies, flush=True)
    finally:
        db_connection.close_session()


if __name__ == "__main__":
    if len(sys.argv) != 4:
        raise SystemExit(
            "Usage: python worker.py PROJECT_ABSOLUTE PIPELINE_UUID PARTITION"
        )
    main(*sys.argv[1:])
