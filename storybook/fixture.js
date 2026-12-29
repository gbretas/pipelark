// Executed inside a network-disabled preview. Every navigation stays in the fixture.
const now = Date.now();
const pipeline = 'daily_orders';
const ids = ['load_orders', 'clean_orders', 'regional_sales', 'warehouse', 'daily_report'];
const pipelines = [pipeline, 'customer_segments', 'inventory_delta', 'payouts', 'refunds', 'subscription_events'];
const blocks = ids.map((uuid, i) => ({
  uuid, kind: ['data_loader', 'transformer', 'transformer', 'data_exporter', 'data_exporter'][i],
  upstream: [[], [ids[0]], [ids[1]], [ids[1]], [ids[2]]][i], language:'python', extension:'py',
  timeout: null,
  output: i > 2 ? undefined : { policy:'shared', consumers:i === 1 ? 2 : 1, suggestion: {
    policy:i === 1 ? 'copy' : 'shared',
    reason:i === 1 ? 'Two consumers read these orders. Verify that neither changes its input.' : 'Only one block reads this output.'
  }}
}));
const sources = [
  '@data_loader\ndef load_orders(**kwargs):\n    import pandas as pd\n    return pd.read_csv("orders.csv")\n',
  '@transformer\ndef clean_orders(orders, **kwargs):\n    return orders.drop_duplicates("order_id")\n',
  '@transformer\ndef regional_sales(orders, **kwargs):\n    return orders.groupby("region").cents.sum()\n',
  '@data_exporter\ndef warehouse(orders, **kwargs):\n    return len(orders)\n',
  '@data_exporter\ndef daily_report(sales, **kwargs):\n    print(sales.sum())\n'
];
const state = scenario === 'stalled' ? 'running' : scenario === 'review' ? 'unknown' : scenario;
const run = {
  pipeline, partition:'demo-031', revision:null, state, blocks:ids,
  completed:state === 'completed' ? 5 : 2, attempts:[1,1,1,0,0], started_ms:now-98000,
  stage_ms:state === 'unknown' ? [610,180] : [610,180,97210], progress_ms:now-97210, stalled:scenario === 'stalled',
  message:state === 'unknown' ? 'Controller disconnected. Check the worker and destination before retrying.'
    : state === 'failed' ? 'regional_sales · Missing column “region”' : 'Running regional_sales'
};
const events = pipelines.map((name, i) => ({
  ...run, pipeline:name, state:i === 1 ? 'failed' : 'completed', partition:'demo-' + (30-i),
  completed:i === 1 ? 2 : 5, block:i === 1 ? ids[2] : ids[4], attempts:5,
  timestamp_ms:now-3600000*(i+1), stage_ms:[610,180,405,800,310], duration_ms:2305+i*250
}));
const incoming = scenario === 'revision' ? 'd83e7a91'.repeat(5) : null;
let revision = incoming ? 'ab92cf12'.repeat(5) : null;
let editorOpened = false;
window.fetch = async (path, options = {}) => {
  const json = value => new Response(JSON.stringify(value), {headers:{'Content-Type':'application/json'}});
  if (options.method && options.method !== 'GET') {
    return new Response('Preview only. No changes were sent.', {status:403});
  }
  if (path === '/api/inspect') return json({
    git_branch:incoming ? 'main' : null, runtime:'native', version:'demo', summary:{plannable:scenario === 'empty' ? 0 : pipelines.length}, role:scenario === 'recovery' ? 'recovery' : 'combined', scheduling:true, can_create:scenario !== 'recovery', can_check:scenario !== 'recovery',
    pipelines:scenario === 'empty' ? [] : pipelines.map(uuid=>({uuid, executable_blocks:5, verdict:'plannable'}))
  });
  if (path.startsWith('/api/plan/')) {
    if (editorOpened) revision = incoming;
    return json({pipeline:path.split('/').pop(), blocks, revision, executor:'local'});
  }
  if (path.startsWith('/api/block/')) {
    editorOpened = true;
    const source = sources[ids.indexOf(path.split('/').pop())];
    return json({code:incoming && revision === incoming ? source.replace('orders.csv', 'orders_v2.csv') : source, revision});
  }
  if (incoming && path.startsWith('/_pipelark/status/')) {
    return json({git_branch:'main', sync:{revision:incoming}});
  }
  if (path.startsWith('/_pipelark/status/')) return json(['running','failed','unknown'].includes(state) ? run : {});
  if (path === '/api/history') return json({events});
  if (path === '/api/runs/active') return json({runs:[run],now_ms:now,stall_seconds:60});
  if (path.startsWith('/api/schedule/')) return json({
    zone:'UTC', settings:{enabled:true, hold_on_failure:scenario === 'review', times:['06:00'], days:[1,2,3,4,5], parameters:{}, revision:1},
    queue:{depth:scenario === 'review' ? 2 : scenario === 'recovery' ? 1 : 0,review_minute:scenario === 'review' ? 29976000 : null}
  });
  return new Response('No sample for this request.', {status:404});
};
