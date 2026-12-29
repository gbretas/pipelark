"""Execute static native blocks with in-memory outputs and no Mage imports."""

import ast
from collections import Counter
from functools import partial
import inspect
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


LANGUAGES = {
    'python': ('py', None),
    'rust': ('rs', 'rustc'),
    'go': ('go', 'go'),
    'typescript': ('ts', 'node'),
    'shell': ('sh', 'sh'),
    'sql': ('sql', None),
}


def invoke(fn, args, variables):
    if any(p.kind == p.VAR_KEYWORD for p in inspect.signature(fn).parameters.values()):
        return fn(*args, **variables)
    return fn(*args)


def register(collection):
    def decorator(fn):
        collection.append(fn)
        return fn
    return decorator


def prepare_python(path, block):
    kind, uuid = block['type'], block['uuid']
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

    code = compile(StripDecorators().visit(tree), str(path), 'exec')
    return partial(execute_python, block, path, code)


def execute_python(block, path, code, args, variables):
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


def reject_constant(value):
    raise ValueError(f'Invalid JSON constant {value}')


def execute_external(root, path, language, tool, inputs, variables):
    try:
        data = json.dumps({'inputs': inputs, 'variables': variables}, allow_nan=False, separators=(',', ':'))
    except (TypeError, ValueError) as error:
        raise ValueError(f'{path.name} requires JSON inputs and variables') from error

    def run(command):
        return subprocess.run(command, cwd=root, input=(data + '\n').encode(),
                              stdout=subprocess.PIPE, check=True).stdout

    # Keep builds inside the parent's block deadline and inherit its process group.
    if language in ('rust', 'go'):
        with TemporaryDirectory(prefix='pipelark-') as directory:
            binary = Path(directory) / 'block'
            if language == 'rust':
                subprocess.run([tool, '--edition=2021', '--crate-name', 'block', path, '-o', binary],
                               cwd=root, check=True)
            else:
                env = dict(os.environ, GOTOOLCHAIN='local', GOPROXY='off', GONOPROXY='none')
                subprocess.run([tool, 'build', '-o', binary, path], cwd=root, env=env, check=True)
            output = run([binary])
    else:
        output = run([tool, path])
    try:
        return json.loads(output.decode('utf-8'), parse_constant=reject_constant)
    except ValueError:
        raise ValueError(f'{path.name} must write one JSON value to stdout. Log to stderr.') from None


def prepare_block(root, block):
    kind, uuid = block['type'], block['uuid']
    language = block.get('language') or 'python'
    if language not in LANGUAGES:
        raise ValueError(f'Unsupported language for {uuid}: {language}')
    extension, command = LANGUAGES[language]
    folder = 'custom' if kind == 'custom' else kind + 's'
    path = (root / folder / f'{uuid}.{extension}').resolve()
    if (not path.is_relative_to(root) or not path.is_file() or not os.access(path, os.R_OK)
            or (block.get('configuration') or {}).get('file_source')):
        raise ValueError(f'Expected a readable local block file at {folder}/{uuid}.{extension}')
    if language == 'python':
        return prepare_python(path, block)
    if language == 'sql':
        return prepare_sql(path, block)
    tool = shutil.which(command)
    if not tool:
        raise ValueError(f'{uuid} requires {command} on PATH for {language}')
    return partial(execute_external, root, path, language, tool)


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
    runners = {key: prepare_block(root, blocks[key]) for key, _ in inputs}
    remaining = Counter(parent for _, parents in inputs for parent in parents)
    cache = {}
    context = variables.get('context', {})
    print('ready', file=replies, flush=True)
    for key, parents in inputs:
        if json.loads(commands.readline()) != key:
            raise ValueError('Block order changed')
        print(1, file=replies, flush=True)
        kwargs = variables
        if (blocks[key].get('language') or 'python') == 'python':
            kwargs = dict(variables, pipeline_uuid=pipeline, block_uuid=key, repo_path=str(root),
                          execution_partition=partition, configuration=blocks[key].get('configuration') or {},
                          context=context, retry={'attempts': 1})
        value = runners[key]([cache[p] for p in parents], kwargs)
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
