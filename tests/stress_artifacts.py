"""Offline S3 and R2 retention and fan-out checks. Requires boto3, pandas and pyarrow."""
import json
import os
import sys
from collections import Counter
from pathlib import Path
from unittest import TestCase
from unittest.mock import patch

import boto3
import pandas as pd
from botocore.stub import ANY, Stubber

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import native

with patch.dict(os.environ, {'AWS_CONFIG_FILE': os.devnull, 'AWS_SHARED_CREDENTIALS_FILE': os.devnull}, clear=True):
    client = boto3.client('s3', region_name='us-west-2', aws_access_key_id='test',
                          aws_secret_access_key='test')
bucket = 'private-example'
prefix = 'pipelark-artifacts/7d/'
rule = {'Status': 'Enabled', 'Filter': {'Prefix': prefix}, 'Expiration': {'Days': 7}}
multipart = {'Status': 'Enabled', 'Filter': {}, 'AbortIncompleteMultipartUpload': {'DaysAfterInitiation': 7}}
spec = dict(bucket=bucket, days=7, blocks=['normalize'], max_bytes=1048576)
s3 = dict(spec, region='us-west-2')
r2 = dict(spec, account_id='0123456789abcdef0123456789abcdef')
aws = dict(AWS_ACCESS_KEY_ID='aws-id', AWS_SECRET_ACCESS_KEY='aws-secret', AWS_SESSION_TOKEN='aws-token')
credentials = dict(R2_ARTIFACTS_ACCESS_KEY_ID='r2-id', R2_ARTIFACTS_SECRET_ACCESS_KEY='r2-secret')
target = dict(Bucket=bucket, Key=prefix + 'sales/run_1/normalize.parquet', Body=ANY, IfNoneMatch='*')
blocks = {'normalize': {'pipelark_output': 'parquet'}}
frame = pd.DataFrame({'cents': [300, 600], 'region': ['east', None]})
check = TestCase()


def writer(provider, **changes):
    env = dict(aws, **credentials, AWS_ENDPOINT_URL_S3='https://ignored.invalid')
    for name, settings in [('S3', s3), ('R2', r2)]:
        pipeline = 'sales' if name == provider else 'other'
        env[f'PIPELARK_{name}_ARTIFACTS'] = json.dumps({pipeline: {**settings, **changes}})
    with (patch.dict(os.environ, env, clear=True),
          patch.object(native, '_pipelark_secrets', credentials.copy(), create=True),
          patch.object(boto3, 'client', return_value=client) as create):
        archive = native.artifact_writer('sales', 'run_1', blocks, Counter(normalize=10))
        assert not native._pipelark_secrets and credentials.keys().isdisjoint(os.environ)
        assert aws.items() <= os.environ.items()
        sdk = create.call_args.kwargs['config']
        assert sdk.ignore_configured_endpoint_urls
        if provider == 'R2':
            create.assert_called_once_with('s3', config=ANY, region_name='auto',
                                           endpoint_url=f"https://{r2['account_id']}.r2.cloudflarestorage.com",
                                           aws_access_key_id='r2-id', aws_secret_access_key='r2-secret')
            assert sdk.request_checksum_calculation == 'when_required'
        else:
            create.assert_called_once_with('s3', config=ANY, region_name='us-west-2')
        return archive


with (patch.dict(os.environ, aws, clear=True), patch.object(boto3, 'client') as create):
    os.environ['PIPELARK_R2_ARTIFACTS'] = json.dumps({'sales': r2})
    with check.assertRaisesRegex(ValueError, 'R2_ARTIFACTS_ACCESS_KEY_ID'):
        native.artifact_writer('sales', 'run_1', blocks, Counter(normalize=10))
    os.environ['PIPELARK_R2_ARTIFACTS'] = json.dumps({'sales': r2})
    os.environ['PIPELARK_S3_ARTIFACTS'] = json.dumps({'sales': s3})
    with check.assertRaisesRegex(ValueError, 'only one'):
        native.artifact_writer('sales', 'run_1', blocks, Counter(normalize=10))
    create.assert_not_called()


with Stubber(client) as stub:
    def lifecycle(provider, rules, versioning=None):
        if provider == 'S3':
            stub.add_response('get_bucket_versioning', versioning or {}, {'Bucket': bucket})
        stub.add_response('get_bucket_lifecycle_configuration', {'Rules': rules}, {'Bucket': bucket})

    for invalid in [dict(account_id='a' * 32 + '.invalid'), dict(endpoint_url='https://ignored.invalid'),
                    dict(aws_secret_access_key='r2-secret')]:
        with check.assertRaisesRegex(ValueError, 'PIPELARK_R2_ARTIFACTS') as error:
            writer('R2', **invalid)
        assert 'r2-secret' not in str(error.exception)

    lifecycle('S3', [rule], {'Status': 'Suspended'})
    with check.assertRaisesRegex(ValueError, 'unversioned'):
        writer('S3')
    lifecycle('R2', [multipart])
    with check.assertRaisesRegex(ValueError, 'expiration'):
        writer('R2')
    lifecycle('R2', [{'Status': 'Enabled', 'Prefix': prefix, 'Expiration': {'Days': 7}}])
    assert callable(writer('R2'))
    stub.add_client_error('get_bucket_lifecycle_configuration', 'AccessDenied', 'r2-secret', 403,
                          expected_params={'Bucket': bucket})
    with check.assertRaisesRegex(ValueError, 'R2 artifact bucket lifecycle') as error:
        writer('R2')
    assert 'r2-secret' not in str(error.exception)

    for provider in ['S3', 'R2']:
        for rules in [[rule, rule], [dict(rule, Expiration={'Days': 30})],
                      [dict(rule, Filter={'Prefix': 'other/'})], [dict(rule, Status='Disabled')]]:
            lifecycle(provider, rules)
            with check.assertRaisesRegex(ValueError, 'expiration'):
                writer(provider)

        lifecycle(provider, [rule])
        store, read, release = native.output_handlers(blocks, writer(provider, max_bytes=1))
        with check.assertRaisesRegex(ValueError, 'max_bytes'):
            store('normalize', frame)

        lifecycle(provider, [rule, multipart] if provider == 'R2' else [rule])
        stub.add_response('put_object', {}, target)
        store, read, release = native.output_handlers(blocks, writer(provider))
        file = store('normalize', frame)
        for _ in range(10):
            output = read('normalize', file)
            pd.testing.assert_frame_equal(output, frame)
            output.loc[0, 'cents'] = 0
        release('normalize', file)
        assert file.closed

        stub.add_client_error('put_object', 'PreconditionFailed', 'r2-secret', 412, expected_params=target)
        with (patch.object(client, 'put_object', wraps=client.put_object) as put,
              check.assertRaisesRegex(RuntimeError, 'write unconfirmed') as error):
            store('normalize', frame)
        assert 'r2-secret' not in str(error.exception)
        put.assert_called_once()
        stub.assert_no_pending_responses()
        print(f'PASS {provider} retention, credentials, size limit, conditional PUT, conflict, ten reads and cleanup')
