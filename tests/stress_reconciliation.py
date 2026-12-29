"""Compare synthetic exports without printing paths or row values."""
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

script = Path(__file__).resolve().parents[1] / 'scripts/reconcile.py'
with TemporaryDirectory() as directory:
    left, right = (Path(directory) / name for name in ('baseline', 'candidate'))

    def check(code, *options):
        result = subprocess.run([sys.executable, '-I', script, left, right,
                                 '--key', 'account', '--key', 'id', *options],
                                text=True, capture_output=True, timeout=20)
        assert result.returncode == code and not result.stderr
        assert 'hidden' not in result.stdout and directory not in result.stdout
        return json.loads(result.stdout)

    rows = [json.dumps(dict(account='hidden', id=i, total=i-400, region=None)) + '\n'
            for i in range(55000)]
    left.write_text(''.join(rows))
    right.write_text(''.join(reversed(rows)))
    assert check(0)['baseline']['rows'] == len(rows)
    left.write_text(''.join(rows[:3]))
    right.write_text(rows[0]*2 + rows[1].replace('-399', '"-399"') + rows[3])
    report = check(1)
    assert all(report[k] == 1 for k in ('missing_keys', 'extra_keys', 'changed_keys',
                                         'candidate_duplicate_keys'))
    right.write_text('{"account":"hidden","id":1,"id":2}\n')
    check(2)
    left.write_text('')
    right.write_text('')
    check(2)
    check(0, '--allow-empty')
    print('PASS 55,000 reordered rows, key and type differences, empty and invalid inputs')
