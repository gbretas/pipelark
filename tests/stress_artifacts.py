"""Offline S3 retention and fan-out checks. Requires boto3, pandas and pyarrow."""
import json
import os
import sys
from collections import Counter
from pathlib import Path
from unittest.mock import patch

import boto3
import pandas as pd
from botocore.stub import ANY, Stubber

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native import artifact_writer, output_handlers

with patch.dict(os.environ, {'AWS_CONFIG_FILE': os.devnull, 'AWS_SHARED_CREDENTIALS_FILE': os.devnull}, clear=True):
    client = boto3.client('s3', region_name='us-west-2', aws_access_key_id='test',
                          aws_secret_access_key='test')
bucket = 'private-example'
prefix = 'pipelark-artifacts/7d/'
rule = {'Status': 'Enabled', 'Filter': {'Prefix': prefix}, 'Expiration': {'Days': 7}}
spec = dict(bucket=bucket, region='us-west-2', days=7, blocks=['normalize'], max_bytes=1048576)
blocks = {'normalize': {'pipelark_output': 'parquet'}}
frame = pd.DataFrame({'cents': [300, 600], 'region': ['east', None]})


def writer(**changes):
    config = json.dumps({'sales': {**spec, **changes}})
    with patch.dict(os.environ, PIPELARK_S3_ARTIFACTS=config), patch.object(boto3, 'client', return_value=client):
        return artifact_writer('sales', 'run_1', blocks, Counter(normalize=10))


with Stubber(client) as stub:
    def lifecycle(rules, versioning=None):
        stub.add_response('get_bucket_versioning', versioning or {}, {'Bucket': bucket})
        stub.add_response('get_bucket_lifecycle_configuration', {'Rules': rules}, {'Bucket': bucket})

    for rules, status in [([rule], {'Status': 'Suspended'}), ([rule, rule], {}),
                          ([dict(rule, Expiration={'Days': 30})], {})]:
        lifecycle(rules, status)
        try:
            writer()
        except ValueError as error:
            assert 'expiration' in str(error)
        else:
            raise AssertionError('Unsafe retention accepted')

    lifecycle([rule])
    store, read, release = output_handlers(blocks, writer(max_bytes=1))
    try:
        store('normalize', frame)
    except ValueError as error:
        assert 'max_bytes' in str(error)
    else:
        raise AssertionError('Oversized artifact accepted')

    lifecycle([rule])
    stub.add_response('put_object', {}, dict(Bucket=bucket, Key=prefix + 'sales/run_1/normalize.parquet',
                                             Body=ANY, IfNoneMatch='*'))
    store, read, release = output_handlers(blocks, writer())
    file = store('normalize', frame)
    for _ in range(10):
        output = read('normalize', file)
        pd.testing.assert_frame_equal(output, frame)
        output.loc[0, 'cents'] = 0
    release('normalize', file)
    assert file.closed
    stub.assert_no_pending_responses()
print('PASS retention, object limit, one conditional PUT, ten isolated reads and cleanup')
