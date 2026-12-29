"""Execute static Python blocks with in-memory outputs and no Mage imports."""

import ast
from collections import Counter
import inspect
import json
import os
from pathlib import Path
import sys


def invoke(fn, args, variables):
    if any(p.kind == p.VAR_KEYWORD for p in inspect.signature(fn).parameters.values()):
        return fn(*args, **variables)
    return fn(*args)


def register(collection):
    def decorator(fn):
        collection.append(fn)
        return fn
    return decorator


def load_code(root, block):
    kind, uuid = block['type'], block['uuid']
    folder = 'custom' if kind == 'custom' else kind + 's'
    path = (root / folder / (uuid + '.py')).resolve()
    if not path.is_relative_to(root) or (block.get('configuration') or {}).get('file_source'):
        raise ValueError(f'Expected a local block file for {uuid}')
    tree = ast.parse(path.read_text(encoding='utf-8'), filename=str(path))
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom) and node.module == 'mage_ai.data_preparation.decorators':
            if any(n.name not in (kind, 'test') or n.asname for n in node.names):
                raise ValueError(f'Unsupported decorator import in {uuid}')
            continue
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            modules = [node.module] if isinstance(node, ast.ImportFrom) else [n.name for n in node.names]
            if any((name or '').split('.')[0] == 'mage_ai' for name in modules):
                raise ValueError(f'{uuid} requires the Mage runtime')
    class StripDecorators(ast.NodeTransformer):
        def visit_ImportFrom(self, node):
            if node.module == 'mage_ai.data_preparation.decorators':
                return ast.copy_location(ast.Pass(), node)
            return node

    return path, compile(StripDecorators().visit(tree), str(path), 'exec')


def execute(block, source, args, variables):
    path, code = source
    functions, checks = [], []
    scope = {'__file__': str(path), '__name__': block['uuid'],
             block['type']: register(functions), 'test': register(checks)}
    exec(code, scope)
    if len(functions) != 1:
        raise ValueError(f"Expected one decorated function in {path.name}")
    value = invoke(functions[0], args, variables)
    outputs = [] if value is None else list(value) if isinstance(value, (tuple, list)) else [value]
    for check in checks:
        invoke(check, outputs, variables)
    return outputs[0] if len(outputs) == 1 else outputs


def main(project, pipeline, partition):
    replies = os.fdopen(os.dup(1), 'w', encoding='utf-8')
    os.dup2(2, 1)
    commands = os.fdopen(os.dup(0), 'r', encoding='utf-8')
    with open(os.devnull) as empty:
        os.dup2(empty.fileno(), 0)
    root = Path(project).resolve()
    os.chdir(root)
    sys.path[:0] = [str(root), str(root.parent)]
    overrides, inputs, defaults, blocks = json.loads(commands.readline())
    variables = {**(defaults or {}), **json.loads(os.environ.pop('PIPELARK_VARIABLES', '{}')), **overrides}
    if '__pipelark_trigger' in variables:
        raise ValueError('Saved triggers require the Mage runtime')
    sources = {key: load_code(root, blocks[key]) for key, _ in inputs}
    remaining = Counter(parent for _, parents in inputs for parent in parents)
    cache = {}
    context = variables.get('context', {})
    print('ready', file=replies, flush=True)
    for key, parents in inputs:
        if json.loads(commands.readline()) != key:
            raise ValueError('Block order changed')
        print(1, file=replies, flush=True)
        kwargs = dict(variables, pipeline_uuid=pipeline, block_uuid=key, repo_path=str(root),
                      execution_partition=partition, configuration=blocks[key].get('configuration') or {},
                      context=context, retry={'attempts': 1})
        value = execute(blocks[key], sources[key], [cache[p] for p in parents], kwargs)
        if remaining[key]:
            cache[key] = value
        del value
        for parent in parents:
            remaining[parent] -= 1
            if not remaining[parent]:
                del cache[parent]
        print('done', file=replies, flush=True)


if __name__ == '__main__':
    main(*sys.argv[1:])
