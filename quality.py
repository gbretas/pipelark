"""Check block outputs against opt-in rules. Messages never include cell values."""

from datetime import date
from decimal import Decimal
from functools import cache
import json
from numbers import Integral, Real
import os
from pathlib import Path
import sys


# Accepted Python types for rows and pandas infer_dtype labels for DataFrames.
_QUALITY_TYPES = {
    'string': (str, {'string'}),
    'integer': (Integral, {'integer'}),
    'number': ((Real, Decimal), {'integer', 'floating', 'mixed-integer-float', 'decimal'}),
    'boolean': (bool, {'boolean'}),
    'datetime': (date, {'datetime64', 'datetime', 'date'}),
}


def _quality_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError
    return result


@cache
def _quality_settings():
    raw = os.environ.get('PIPELARK_QUALITY')
    if raw is None:
        return {}
    try:
        settings = json.loads(raw, object_pairs_hook=_quality_object)
        if type(settings) is not dict:
            raise ValueError
        return settings
    except (ValueError, RecursionError):
        raise ValueError('Check PIPELARK_QUALITY JSON and duplicate keys') from None


def validate_quality(root):
    """Reject rules for pipelines missing from the project. Call once before the first block."""
    settings = _quality_settings()
    if not settings:
        return
    # Compare listed names so IDs match exactly and never act as paths.
    known = {path.parent.name for path in Path(root, 'pipelines').glob('*/metadata.yaml')}
    unknown = settings.keys() - known
    if unknown:
        raise ValueError(f"PIPELARK_QUALITY names unknown pipelines: {', '.join(sorted(unknown))}")


@cache
def quality_rules(pipeline):
    """Return the validated rules by block. Call before the first block to reject bad settings."""
    settings = _quality_settings()
    try:
        rules = settings.get(pipeline, {})
        for rule in rules.values():
            columns = rule.get('columns', {})
            not_null, unique = rule.get('not_null', []), rule.get('unique', [])
            low, high = rule.get('min_rows', 0), rule.get('max_rows', sys.maxsize)
            if (not rule or rule.keys() - {'columns', 'not_null', 'unique', 'min_rows', 'max_rows'}
                    or type(columns) is not dict or set(columns.values()) - _QUALITY_TYPES.keys()
                    or type(not_null) is not list or type(unique) is not list
                    or any(type(name) is not str for name in [*not_null, *unique])
                    or len(set(unique)) != len(unique)
                    or type(low) is not int or type(high) is not int or not 0 <= low <= high):
                raise ValueError
        return rules
    except (ValueError, TypeError, AttributeError, RecursionError):
        raise ValueError(
            'Check PIPELARK_QUALITY columns, not_null, unique, min_rows and max_rows'
        ) from None


def _quality_null(cell):
    if cell is None:
        return True
    try:
        return bool(cell != cell)
    except TypeError:
        return True  # pandas.NA has no truth value.
    except ValueError:
        return False  # Arrays compare element by element.


def _quality_frame(frame, names, columns, not_null, unique):
    from pandas.api.types import infer_dtype

    missing = names - set(frame.columns)
    if missing:
        return missing, set(), set(), 0
    wrong = set()
    for name, kind in columns.items():
        cells = frame[name].dropna()
        if len(cells) and infer_dtype(cells) not in _QUALITY_TYPES[kind][1]:
            wrong.add(name)
    nulls = {name for name in not_null if frame[name].isna().any()}
    duplicates = int(frame[unique].dropna().duplicated().sum()) if unique else 0
    return missing, wrong, nulls, duplicates


def _quality_rows(rows, names, columns, not_null, unique):
    missing, wrong, nulls, seen, duplicates = set(), set(), set(), set(), 0
    for row in rows:
        missing.update(names - row.keys())
        for name, kind in columns.items():
            cell = row.get(name)
            if not _quality_null(cell) and (not isinstance(cell, _QUALITY_TYPES[kind][0])
                                            or (type(cell) is bool and kind != 'boolean')):
                wrong.add(name)
        nulls.update(name for name in not_null if name in row and _quality_null(row[name]))
        key = tuple(row.get(name) for name in unique)
        if key and not any(map(_quality_null, key)):
            duplicates += key in seen
            seen.add(key)
    return missing, wrong, nulls, duplicates


def check_quality(pipeline, block_id, value):
    """Raise ValueError if a configured block output breaks its rules. Never changes the value."""
    rule = quality_rules(pipeline).get(block_id)
    if rule is None:
        return
    columns, not_null, unique = rule.get('columns', {}), rule.get('not_null', []), rule.get('unique', [])
    names = {*columns, *not_null, *unique}
    pandas = sys.modules.get('pandas')
    if pandas is not None and isinstance(value, pandas.DataFrame):
        if names and not value.columns.is_unique:
            raise ValueError(f'{block_id} failed quality checks: repeated column names')
        inspect_output = _quality_frame
    else:
        # The worker unwraps a one-item list, so a single row arrives as a dict.
        value = [value] if isinstance(value, dict) else value
        if not isinstance(value, list) or not all(isinstance(row, dict) for row in value):
            raise ValueError(f'{block_id} quality checks require one pandas DataFrame or a list of JSON objects')
        inspect_output = _quality_rows
    try:
        missing, wrong, nulls, duplicates = inspect_output(value, names, columns, not_null, unique)
    except TypeError:
        raise ValueError(f'{block_id} quality checks require scalar cells in unique columns') from None

    problems = [f"{label} {', '.join(sorted(found))}" for label, found in (
        ('missing columns', missing), ('unexpected types in', wrong), ('nulls in', nulls)) if found]
    if duplicates:
        problems.append(f"{duplicates} duplicate rows by {', '.join(unique)}")
    low, high = rule.get('min_rows', 0), rule.get('max_rows', sys.maxsize)
    if not low <= len(value) <= high:
        expected = f'{low} to {high}' if 'max_rows' in rule else f'at least {low}'
        problems.append(f'{len(value)} rows, expected {expected}')
    if problems:
        raise ValueError(f"{block_id} failed quality checks: {'; '.join(problems)}")
