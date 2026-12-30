"""Cross-check local Python worker checkpoints through all three clients."""
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from stress_operations import server, wait


def main():
    with TemporaryDirectory() as tmp:
        home = Path(tmp)
        with server(home, 'write') as (cli, mcp, bridge):
            loader = home / 'project/data_loaders/orders.py'
            original = loader.read_text()
            for state, action in [
                ('failed', "data = b'x' * (32 * 1024 * 1024); raise ValueError('private-marker')"),
                ('cancelled', 'import time; time.sleep(20)'),
                ('completed', None),
            ]:
                loader.write_text(original if action is None else
                                  '@data_loader\ndef orders(**kwargs):\n    ' + action + '\n')
                partition = cli('runs.start', 'daily_sales')['partition']
                if state == 'cancelled':
                    wait(lambda: mcp('runs.status', 'daily_sales')['attempts'][0] == 1)
                    bridge('runs.stop', 'daily_sales', partition=partition)
                wait(lambda: cli('runs.status', 'daily_sales')['state'] == state)
                events = cli('runs.history')['events']
                assert events == mcp('runs.history')['events'] == bridge('runs.history')['events']
                assert 'private-marker' not in str(events)
                assert events[0]['partition'] == partition and events[0]['state'] == state
                assert events[1]['worker_usage'] is None
                sample = events[0]['worker_usage']
                if sys.platform in ('linux', 'darwin'):
                    assert sample['phase'] == ('before' if state == 'cancelled' else 'after')
                    assert sample['cpu_ms'] > 0 and sample['peak_rss_bytes'] > 0
                    if state == 'failed':
                        assert sample['peak_rss_bytes'] >= 32 * 1024 * 1024
                print(state, sample)


if __name__ == '__main__':
    main()
