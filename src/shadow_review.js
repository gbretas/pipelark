// Embedded in Studio alongside its text-only element helper.
function renderShadowReview(host) {
  const file = element('input');
  file.type = 'file';
  file.accept = '.json,application/json';
  file.setAttribute('aria-label', 'Choose a Shadow Mode or parity report');
  file.style.maxWidth = '100%';
  const message = element('p');
  message.setAttribute('role', 'status');
  const results = element('div');
  host.replaceChildren(element('h3', '', 'Shadow Mode'),
    element('p', '', 'Choose a JSON report from pipelark shadow or parity (up to 8 MiB). It stays in this browser. Never select raw exports.'),
    file, message, results);

  const labels = {match:'Matched', different:'Different', error:'Incomplete evidence'};
  const colors = {match:'var(--teal)', different:'var(--red)', error:'var(--amber)'};
  const metrics = ['changed_keys', 'missing_keys', 'extra_keys', 'baseline_duplicate_keys', 'candidate_duplicate_keys'];
  const count = value => Number.isSafeInteger(value) && value >= 0;
  const statusOf = totals => totals.error ? 'error' : totals.different ? 'different' : 'match';
  function requireValid(condition) {
    if (!condition) throw new Error('Invalid report');
  }

  // Never echo arbitrary error strings, paths or row data from an imported file.
  function problem(row) {
    const codes = ['invalid_arguments', 'invalid_manifest', 'manifest_too_large', 'too_many_checks',
      'invalid_check', 'invalid_file', 'reused_file', 'file_changed', 'read_failed', 'storage_failed',
      'line_too_long', 'expected_object', 'invalid_key', 'invalid_json', 'empty_export'];
    requireValid(codes.includes(row.error));
    const side = row.side === 'baseline' ? 'Mage' : row.side === 'candidate' ? 'Pipelark'
      : row.side === 'manifest' ? 'Manifest' : '';
    return [row.error.replaceAll('_', ' '), side, count(row.line) && row.line ? 'line ' + row.line : '']
      .filter(Boolean).join(' · ');
  }

  function validate(report) {
    const shadow = report.format === 'pipelark-shadow-v1';
    requireValid(shadow || report.format === 'pipelark-parity-v1');
    if (report.status === 'error' && report.error) return {failure:problem(report)};
    const parts = shadow ? report.partitions : [report];
    requireValid(Array.isArray(parts) && parts.length && parts.length <= 10000);
    const totals = {match:0, different:0, error:0};
    const rows = [];
    let streak = 0;
    for (const [i, part] of parts.entries()) {
      requireValid(Array.isArray(part.checks) && part.checks.length && part.total === part.checks.length);
      if (shadow) requireValid(part.partition === i + 1 && part.total === parts[0].total && parts.length * part.total <= 10000);
      const summary = {match:0, different:0, error:0};
      let first = null;
      for (const [j, row] of part.checks.entries()) {
        requireValid(row.index === j + 1);
        if (row.status === 'error') {
          problem(row);
        } else {
          const {baseline:a, candidate:b} = row;
          requireValid([a.rows, b.rows, a.null_fields, b.null_fields, ...metrics.map(key => row[key])].every(count));
          const different = metrics.some(key => row[key] > 0);
          requireValid(row.status === (different ? 'different' : 'match') && !row.error);
          if (!different) requireValid(a.rows === b.rows && a.null_fields === b.null_fields);
        }
        if (first === null && row.status !== 'match') first = row.index;
        summary[row.status]++;
        totals[row.status]++;
        rows.push({row, partition:i + 1, first:first === row.index});
      }
      requireValid(Object.keys(summary).every(key => summary[key] === part.summary[key]));
      requireValid(statusOf(summary) === part.status && (!shadow || part.first_issue === first));
      streak = first === null ? streak + 1 : 0;
    }
    requireValid(statusOf(totals) === report.status && (!shadow || report.consecutive_matches === streak));
    return {rows, totals, shadow, streak, partitions:parts.length};
  }

  function display({failure, rows, totals, shadow, streak, partitions}) {
    if (failure) {
      message.style.color = colors.error;
      message.textContent = 'Incomplete evidence · ' + failure + '. Correct the input and generate a new report.';
      return;
    }
    const status = statusOf(totals);
    message.style.color = colors[status];
    message.textContent = labels[status] + ' · ' + totals.match + ' matched · ' +
      totals.different + ' different · ' + totals.error + ' incomplete';
    if (shadow) results.append(element('p', '', 'Partitions: ' + partitions + ' · Consecutive matches at the end: ' + streak));
    results.append(element('small', '', 'Only supplied checks are covered. Verify partition coverage and external writes separately.'));

    const issues = rows.filter(item => item.row.status !== 'match');
    const filter = element('input');
    filter.type = 'checkbox';
    filter.checked = issues.length > 0;
    if (issues.length && issues.length < rows.length) {
      const label = element('label');
      label.append(filter, 'Show only differences and incomplete checks');
      results.append(label);
    }
    const list = element('div');
    const previous = element('button', '', 'Previous');
    const next = element('button', '', 'Next');
    previous.type = next.type = 'button';
    const range = element('small');
    range.setAttribute('aria-live', 'polite');
    results.append(list, previous, range, next);
    const size = 20;
    function page(start) {
      const items = filter.checked ? issues : rows;
      const end = Math.min(start + size, items.length);
      previous.hidden = next.hidden = items.length <= size;
      previous.disabled = !start;
      next.disabled = end === items.length;
      previous.onclick = () => page(start - size);
      next.onclick = () => page(end);
      range.textContent = ' ' + (start + 1) + '–' + end + ' of ' + items.length + ' checks ';
      list.replaceChildren();
      for (const {row, partition, first} of items.slice(start, end)) {
        const card = element('article');
        card.style.cssText = 'margin:10px 0;padding:10px 12px;background:var(--surface);border-left:3px solid ' + colors[row.status];
        const title = (shadow ? 'Partition ' + partition + ' · ' : '') + 'Check ' + row.index;
        const badge = element('strong', '', labels[row.status] + (first ? ' · First issue' : ''));
        badge.style.color = colors[row.status];
        card.append(element('div', 'eyebrow', title), badge);
        if (row.status === 'error') {
          card.append(element('div', '', problem(row)));
        } else {
          const {baseline:a, candidate:b} = row;
          if (row.status === 'different') {
            card.append(element('div', '', 'Changed keys: ' + row.changed_keys + ' · Missing: ' + row.missing_keys + ' · Extra: ' + row.extra_keys),
              element('div', '', 'Duplicate keys · Mage: ' + row.baseline_duplicate_keys + ' · Pipelark: ' + row.candidate_duplicate_keys));
          }
          card.append(element('small', '', 'Rows · Mage: ' + a.rows + ' · Pipelark: ' + b.rows));
        }
        list.append(card);
      }
    }
    filter.onchange = () => page(0);
    page(0);
  }

  file.onchange = async () => {
    const selected = file.files[0];
    results.replaceChildren();
    message.style.color = colors.error;
    message.textContent = '';
    if (!selected) return;
    if (selected.size > 8 * 1024 * 1024) {
      message.textContent = 'Report exceeds 8 MiB. Choose a smaller report.';
      return;
    }
    try {
      const text = await selected.text();
      if (file.files[0] !== selected) return;
      display(validate(JSON.parse(text)));
    } catch {
      if (file.files[0] !== selected) return;
      results.replaceChildren();
      message.textContent = 'Incomplete evidence. Choose a valid, consistent Shadow Mode or parity v1 JSON report.';
    }
  };
}
