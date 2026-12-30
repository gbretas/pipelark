// Rounds 76–95. Node + Playwright Chromium, with an isolated native Studio build.
// node tests/stress_ui.mjs target/release/pipelark
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

const { chromium } = createRequire(import.meta.url)('playwright');
const bin = realpathSync(process.argv[2]);
const origin = 'http://127.0.0.1:7793';
const home = mkdtempSync(join(realpathSync(tmpdir()), 'pipelark-ui-'));
const project = join(home, 'demo');
const env = { PATH: process.env.PATH, HOME: home, TMPDIR: home, PYTHONNOUSERSITE: '1' };
const desktop = { width: 1360, height: 880 };
let server, browser, requests = 0, starts = 0, passed = 0;
const errors = [];
const read = path => readFileSync(join(project, path), 'utf8');
const write = (path, value) => writeFileSync(join(project, path), value);

function seed() {
  execFileSync(bin, ['init', project], { cwd: home, env });
  const loader = { uuid: 'orders', type: 'data_loader' };
  for (let i = 0; i < 200; i++) {
    const id = 'sample_' + i;
    mkdirSync(join(project, 'pipelines', id));
    write('pipelines/' + id + '/metadata.yaml', JSON.stringify({ uuid: id, blocks: [loader] }));
  }
  mkdirSync(join(project, 'data_exporters'), { recursive: true });
  write('data_exporters/publish.py', '@data_exporter\ndef publish(*args, **kwargs): pass\n');
  write('pipelines/sample_0/metadata.yaml', JSON.stringify({ uuid: 'sample_0', blocks: [
    loader, { uuid: 'publish', type: 'data_exporter', upstream_blocks: ['orders'] },
  ] }));
  mkdirSync(join(project, 'pipelines/broken'));
  write('pipelines/broken/metadata.yaml', 'blocks: []');
  const blocks = Array.from({ length: 80 }, (_, i) => ({
    uuid: 'step_' + i, type: 'transformer', upstream_blocks: ['orders'],
  }));
  for (const { uuid } of blocks) write('transformers/' + uuid + '.py', '# ' + uuid + '\n');
  mkdirSync(join(project, 'pipelines/wide'));
  write('pipelines/wide/metadata.yaml', JSON.stringify({ blocks: [loader, ...blocks] }));
}

async function exercise(context) {
  const page = await context.newPage();
  const find = selector => page.locator(selector);
  const click = selector => find(selector).click();
  const visible = selector => find(selector).waitFor();
  const code = find('#code'), search = find('#search'), variables = find('#variables');
  const pipeline = id => page.locator('.pipeline').filter({ has: page.getByText(id, { exact: true }) });
  const ready = async name => {
    await page.locator('#filename').filter({ hasText: name }).waitFor();
    await visible('#code:not([readonly])');
  };
  const state = value => visible('#state[data-state=' + value + ']');
  const started = performance.now();
  let last = started;
  function pass(id, label) {
    assert.equal(id, 76 + passed);
    assert.deepEqual(errors, []);
    const now = performance.now();
    console.log(id, label, Math.round(now - last) + 'ms');
    last = now;
    passed++;
  }

  await page.goto(origin);
  await ready('orders.py');
  assert.equal(await find('.pipeline').count(), 203);
  assert.equal(await find('.pipeline .issue').count(), 1);
  assert.equal(await find('#title').textContent(), 'daily_sales');
  await click('#issues');
  assert.equal(await find('.pipeline').count(), 1);
  await click('#allPlans');
  assert.equal(await find('.pipeline').count(), 203);
  const source = read('transformers/summary.py');
  write('transformers/summary.py', 'from mage_ai.io.config import ConfigFileLoader');
  await click('#check');
  await visible('#reviewSource button:text-is("summary")');
  await ready('summary.py');
  assert.match(await find('#scanResult').textContent(), /1 with source issues/);
  await pipeline('sample_0').click();
  await ready('orders.py');
  await click('#openSettings');
  await visible('#exportReview:text("sample_0")');
  assert.match(await find('#exportReview').textContent(), /publish/);
  await click('#closeSettings');
  await pipeline('daily_sales').click();
  await ready('summary.py');
  await click('#openSettings');
  assert(await find('#exportReview').isHidden());
  await click('#closeSettings');
  write('transformers/summary.py', source);
  await click('#refresh');
  await ready('orders.py');
  pass(76, '203 pipelines, skip invalid first entry');

  await page.keyboard.press('/');
  assert(await search.evaluate(el => el === document.activeElement));
  await search.fill('nothing_here');
  await visible('#pipelines :text("No matching pipelines")');
  await click('#emptySearch button');
  await search.fill('  SAMPLE 19  ');
  assert.equal(await find('.pipeline').count(), 11);
  await search.press('Enter');
  await visible('#title:text-is("sample_19")');
  await ready('orders.py');
  pass(77, 'keyboard search, empty result and case-insensitive selection');

  await page.setViewportSize({ width: 375, height: 812 });
  await click('#menu');
  assert(await find('main').evaluate(el => el.inert));
  await search.fill('wide');
  await pipeline('wide').click();
  await ready('orders.py');
  assert(await find('#sidebar').isHidden());
  assert(await find('main').evaluate(el => !el.inert && document.documentElement.scrollWidth <= innerWidth));
  await page.setViewportSize(desktop);
  await search.fill('');
  pass(78, 'mobile drawer, selection and desktop resize');

  assert.equal(await find('.node').count(), 81);
  assert.equal(await find('#edges .linked').count(), 80);
  await click('#showOrder');
  await find('.step').last().click();
  await ready('step_79.py');
  assert.equal(await code.inputValue(), '# step_79\n');
  await click('#showGraph');
  assert.equal(await find('#edges .linked').count(), 1);
  assert.equal(await find('.node[aria-pressed=true] .block-name').textContent(), 'step_79');
  pass(79, '81 nodes, order to graph selection and links');

  await click('#fit');
  assert.equal(await find('#scale').textContent(), '20%');
  assert(await find('#out').isDisabled());
  await click('#scale');
  for (let i = 0; i < 6; i++) await click('#in');
  assert(await find('#in').isDisabled());
  assert.equal(await find('#scale').textContent(), '160%');
  await click('#scale');
  assert.equal(await find('#scale').textContent(), '100%');
  for (let i = 0; i < 8; i++) await click('#out');
  assert.equal(await find('#scale').textContent(), '20%');
  assert(await find('#out').isDisabled());
  pass(80, 'fit oversized graph, zoom bounds and reset');

  await pipeline('broken').click();
  await visible('#retryPlan');
  assert(await find('#start').isDisabled());
  assert(await code.isHidden());
  write('pipelines/broken/metadata.yaml', 'blocks: [{uuid: orders, type: data_loader}]');
  await click('#retryPlan');
  await ready('orders.py');
  await state('ready');
  pass(81, 'invalid plan repaired on disk, reload without navigation');

  await click('#openSettings');
  await click('[aria-controls="connectionSettings"]');
  await visible('#connectionSettings small:text-is("Existing database file required")');
  await click('[aria-controls="alertSettings"]');
  await visible('#notifyCancelled');
  assert.equal(await find('#notifyCancelled').isChecked(), false);
  await click('#notifyCancelled');
  await click('#deliveryForm button');
  await visible('#deliveryHint:text("Saved.")');
  assert.equal(JSON.parse(readFileSync(join(home, 'alerts.json'), 'utf8')).notify_cancelled, true);
  await page.keyboard.press('Escape');

  await click('#connectAgent');
  assert.equal(await find('#agentUrl').inputValue(), origin + '/mcp');
  assert(!(await find('#agentUrl').isEditable()));
  await page.keyboard.press('Escape');
  assert(await find('#settingsDialog').isHidden());
  assert.equal(await find('#title').textContent(), 'broken');
  pass(82, 'MCP dialog follows the isolated origin and preserves selection');

  await click('#new');
  await find('#pipelineName').fill('bad name');
  await click('#submitCreate');
  assert(await find('#pipelineName').evaluate(el => el.validity.patternMismatch));
  await find('#pipelineName').fill('daily_sales');
  await click('#submitCreate');
  await visible('#createError:text("already exists")');
  assert.equal(await find('.pipeline').count(), 203);
  await click('#cancelCreate');
  pass(83, 'invalid ID and server-side duplicate rejection');

  await click('#new');
  await find('#pipelineName').fill('offline_sql');
  await find('#language').selectOption('sql');
  await click('#submitCreate');
  assert(await find('#connection').evaluate(el => el.validity.valueMissing));
  await find('#connection').fill('fixture_only');
  await click('#submitCreate');
  await ready('load_offline_sql.sql');
  assert.equal(await code.inputValue(), 'SELECT 42 AS value;\n');
  assert.match(read('pipelines/offline_sql/metadata.yaml'), /connection: 'fixture_only'/);
  pass(84, 'SQL alias validation and persisted starter without connecting');

  const sqlPath = 'data_loaders/load_offline_sql.sql';
  const other = await context.newPage();
  await other.goto(origin);
  await other.getByText('offline_sql', { exact: true }).click();
  await other.locator('#code:not([readonly])').waitFor();
  await other.locator('#code').fill('SELECT 77;\n');
  await other.locator('#save').click();
  await other.locator('#fileState:text-is("Saved")').waitFor();
  await other.close();
  await code.fill('SELECT 99;\n');
  await click('#save');
  await visible('#editError:text("File changed")');
  assert.equal(read(sqlPath), 'SELECT 77;\n');
  assert.equal(await code.inputValue(), 'SELECT 99;\n');
  page.once('dialog', dialog => dialog.accept());
  await click('#reloadCode');
  await ready('load_offline_sql.sql');
  assert.equal(await code.inputValue(), 'SELECT 77;\n');
  pass(85, 'two tabs, stale save rejected and reload accepted');

  await pipeline('daily_sales').click();
  await ready('orders.py');
  const nodes = find('.node');
  for (let i = 0; i < 24; i++) await nodes.nth(i % 4).click();
  await ready('summary.py');
  assert.equal(await code.inputValue(), read('transformers/summary.py'));
  assert.equal(await find('#edges .linked').count(), 2);
  pass(86, '24 block changes end on the correct join and source');

  const original = await code.inputValue();
  await code.fill('# draft');
  assert(await find('#start').isDisabled());
  page.once('dialog', dialog => dialog.dismiss());
  await pipeline('wide').click();
  assert.equal(await code.inputValue(), '# draft');
  assert.equal(await find('#title').textContent(), 'daily_sales');
  page.once('dialog', dialog => dialog.accept());
  await nodes.first().click();
  await ready('orders.py');
  assert(await find('#dirty').isHidden());
  pass(87, 'unsaved draft blocks run, declined and accepted navigation');

  await nodes.last().click();
  await ready('summary.py');
  const before = (await find('#map').boundingBox()).height;
  await find('#split').press('End');
  assert((await find('#map').boundingBox()).height > before);
  await find('#split').press('Enter');
  assert.equal((await find('#map').boundingBox()).height, before);
  await click('#expand');
  await code.fill('def demo():');
  await code.press('Enter');
  await code.press('Tab');
  assert.equal(await code.inputValue(), 'def demo():\n        ');
  await code.press('Escape');
  assert(await find('#monitor').isVisible());
  await code.fill(original);
  assert(await find('#save').isDisabled());
  pass(88, 'expanded editor, indentation, Escape and clean buffer');

  const path = 'transformers/summary.py';
  const large = '# <b>café</b> 12345\n'.repeat(8000) + original;
  write(path, large.replaceAll('\n', '\r\n'));
  await click('#reloadCode');
  await ready('summary.py');
  await code.focus();
  await page.keyboard.insertText('# edited ');
  assert.equal(await find('#paint b').count(), 0);
  assert.equal(await find('#gutter').textContent().then(s => s.split('\n').length), large.split('\n').length);
  await code.press('Control+s');
  await visible('#fileState:text-is("Saved")');
  assert.equal(read(path), '# edited ' + large.replaceAll('\n', '\r\n'));
  pass(89, '8000 Unicode comment lines, shortcut save and CRLF preservation');

  for (const input of ['{', 'null', '[]', '{"retry":2}', '{"execution_partition":"x"}']) {
    await variables.fill(input);
    await click('#start');
    await visible('#variableError');
    assert(await variables.evaluate(el => document.activeElement === el));
  }
  assert.equal(starts, 0);
  pass(90, 'five malformed or reserved overrides blocked before dispatch');

  async function save(value) {
    await code.fill(value);
    await click('#save');
    await visible('#fileState:text-is("Saved")');
  }
  await save(original.replace('    report =', "    assert kwargs['currency'] == 'EUR'\n    report ="));
  await variables.fill('');
  await click('#runFields');
  await find('#paramRows input').first().fill('currency');
  await find('#paramRows input').last().fill('EUR');
  await click('#paramsForm .primary');
  assert.deepEqual(JSON.parse(await variables.inputValue()), {currency:'EUR'});
  await click('#start');
  await state('completed');
  assert.equal(await variables.inputValue(), '');
  assert.equal(await find('#progress').textContent(), '4 / 4 blocks');
  assert.equal(await find('.node [data-state=completed]').count(), 4);
  pass(91, 'four real Python blocks with a one-run currency override');

  await click('#start');
  await state('failed');
  assert.equal(await find('#progress').textContent(), '3 / 4 blocks');
  assert.equal(await find('.node [data-state=failed]').count(), 1);
  await save(original);
  await click('#start');
  await state('completed');
  await click('#runSteps summary');
  assert.equal(await find('#actualOrder [data-state=completed]').count(), 4);
  pass(92, 'override expires, failed join repaired and rerun');

  await save('import time\n@transformer\ndef summary(*args, **kwargs):\n    time.sleep(15)\n');
  await click('#start');
  await state('running');
  await visible('#message:text("summary")');
  assert(!(await code.isEditable()));
  assert(await find('#new').isDisabled());
  page.once('dialog', dialog => dialog.dismiss());
  await click('#stop');
  await state('running');
  page.once('dialog', dialog => dialog.accept());
  await click('#stop');
  await state('cancelled');
  await ready('summary.py');
  await save(original);
  pass(93, 'running editor lock, decline stop, cancel worker and unlock');

  await click('#historyTab');
  await visible('#history .event:nth-child(4)');
  assert.deepEqual(await find('#history .status').allTextContents(), ['Cancelled','Completed','Failed','Completed']);
  await find('.event summary').first().click();
  await visible('.event[open] dd:text-is("summary")');
  const partition = await find('.event[open] dt:text-is("Partition") + dd').textContent();
  assert.ok(partition.startsWith('pipelark_'));
  if (['linux', 'darwin'].includes(process.platform)) {
    await visible('.event[open] dd:text-is("Before block · partial")');
    await visible('.event[open] dt:text-is("Worker CPU")');
    await visible('.event[open] dt:text-is("Peak RSS")');
  }
  await pipeline('offline_sql').click();
  await ready('load_offline_sql.sql');
  await click('#historyTab');
  await visible('#history :text("No recent runs")');
  assert.equal(await find('.event').count(), 0);
  await click('#openOverview');
  await visible('#overviewList li:nth-child(4)');
  await find('#overviewSearch').fill(partition);
  assert.equal(await find('#overviewList li').count(), 1);
  assert.equal(await find('#overviewList .run-reference .mono').textContent(), partition);
  await find('#overviewSearch').fill('');
  await click('#overviewStats [value="failed"]');
  assert.equal(await find('#overviewList li').count(), 1);
  await click('#overviewList .overview-grid');
  await ready('summary.py');
  assert.equal(await find('#title').textContent(), 'daily_sales');
  await click('#scheduleEdit');
  await click('#savedFields');
  await find('#paramRows input').first().fill('batch');
  await find('#paramRows select').selectOption('Number');
  await find('#paramRows input').last().fill('42');
  await click('#paramsForm .primary');
  assert.deepEqual(JSON.parse(await find('#defaults').inputValue()), {batch:42});
  await find('#enabled').uncheck();
  await click('#saveSchedule');
  await find('#scheduleDialog').waitFor({state:'hidden'});
  await visible('#scheduleToggle:text-is("Resume")');
  await click('#scheduleEdit');
  assert.deepEqual(JSON.parse(await find('#defaults').inputValue()), {batch:42});
  for (const kind of ['monthly', 'last_day', 'interval', 'weekly']) {
    await find('#repeatKind').selectOption(kind);
    if (kind === 'monthly') await find('#monthDay').fill('29');
    if (kind === 'interval') await find('#anchorDate').fill('2028-02-29');
    await click('#saveSchedule');
    await find('#scheduleDialog').waitFor({state:'hidden'});
    await click('#scheduleEdit');
    assert.equal(await find('#repeatKind').inputValue(), kind);
    if (kind === 'monthly') assert.equal(await find('#monthDay').inputValue(), '29');
    if (kind === 'interval') assert.equal(await find('#anchorDate').inputValue(), '2028-02-29');
  }
  await click('#closeSchedule');
  pass(94, 'history isolation, failed block navigation and typed schedule defaults');

  await Promise.all(Array.from({ length: 8 }, async (_, i) => {
    const tab = await context.newPage();
    await tab.goto(origin);
    const id = 'sample_' + (100 + i);
    await tab.locator('#search').fill(id);
    assert.equal(await tab.locator('.pipeline').count(), 1);
    await tab.locator('#search').press('Enter');
    await tab.locator('#title:text-is("' + id + '")').waitFor();
    await tab.locator('#code:not([readonly])').waitFor();
    assert.equal(await tab.locator('#code').inputValue(), read('data_loaders/orders.py'));
    assert.equal(await tab.locator('.node').count(), 1);
    await tab.close();
  }));
  assert.equal(starts, 4);
  pass(95, 'eight concurrent tabs load independent pipelines');
  console.log(passed, 'passed,', requests, 'local requests,', starts, 'runs,',
    Math.round(performance.now() - started) + 'ms');
}

try {
  seed();
  env.PIPELARK_CONNECTIONS = JSON.stringify({
    fixture_only: {driver:'sqlite', env:'DB_PATH', require_existing:true},
  });
  env.PIPELARK_ALERTS_FILE = join(home, 'alerts.json');
  writeFileSync(env.PIPELARK_ALERTS_FILE, '{"stall_seconds":900}', {mode:0o600});
  mkdirSync(join(home, 'schedules'), {mode:0o700});
  server = spawn(bin, ['serve', project], {
    cwd: home, env: { ...env, PIPELARK_SCHEDULE_FILE:join(home, 'schedules', 'state.json'), PIPELARK_BIND: new URL(origin).host }, stdio: ['ignore', 'ignore', 'pipe'],
  });
  const lines = createInterface({ input: server.stderr });
  const [line] = await Promise.race([
    once(lines, 'line'), once(server, 'exit').then(() => { throw Error('Studio did not start'); }),
  ]);
  assert.equal(line, 'Pipe Studio ready at ' + origin);
  browser = await chromium.launch({
    headless: true, executablePath: process.env.CHROMIUM_PATH, env,
    args: ['--disable-background-networking', '--disable-extensions', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'],
  });
  console.log('Chromium', browser.version());
  const context = await browser.newContext({ viewport: desktop, serviceWorkers: 'block' });
  context.setDefaultTimeout(6000);
  context.on('page', page => page.on('pageerror', error => errors.push(error.message)));
  await context.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) {
      errors.push('Blocked non-Studio request');
      return route.abort();
    }
    requests++;
    if (url.pathname.startsWith('/_pipelark/run/')) starts++;
    return route.continue();
  });
  await exercise(context);
} finally {
  await browser?.close();
  if (server?.kill()) await once(server, 'exit');
  rmSync(home, { recursive: true });
}
