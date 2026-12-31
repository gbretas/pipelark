// Runs inside the Studio module with compareRuns, comparisonGroups, element and duration.

// Blocks run one at a time, so block changes plus time outside blocks equal the duration change.
function blockChanges(a, b) {
  if (!a.stage_ms?.length || !b.stage_ms?.length) return null;
  const times = event => new Map(event.stage_ms.map((ms, i) => [event.blocks[i], ms]));
  const before = times(a), after = times(b);
  const changes = Array.from(new Set([...before.keys(), ...after.keys()]), name => ({
    name,
    ms:(after.get(name) ?? 0) - (before.get(name) ?? 0),
    note:!before.has(name) ? (a.blocks.includes(name) ? 'not reached in A' : 'added in B')
      : !after.has(name) ? (b.blocks.includes(name) ? 'not reached in B' : 'removed in B') : ''
  })).sort((x, y) => Math.abs(y.ms) - Math.abs(x.ms));
  const sum = items => items.reduce((total, item) => total + item.ms, 0);
  const rows = [...changes.slice(0, 5), {name:'Other blocks', ms:sum(changes.slice(5))},
    {name:'Outside blocks', ms:b.duration_ms - a.duration_ms - sum(changes)}].filter(row => row.ms);

  const section = element('section');
  section.append(element('h3', 'eyebrow', 'Where the time changed · B − A'));
  if (!rows.length) section.append(element('p', '', 'No change'));
  const list = element('ul');
  for (const {name, ms, note} of rows) {
    const item = element('li', '', name + ' · ');
    item.append(element('span', ms > 0 ? 'slower' : 'faster', (ms > 0 ? '+' : '−') + duration(Math.abs(ms))),
      note ? ' · ' + note : '');
    list.append(item);
  }
  if (rows.length) section.append(list);
  return section;
}

// Rows come from the History tab, newest first, each with its event and details entry.
function setupRunComparison(rows) {
  const groups = comparisonGroups(rows.map(row => row.event));
  for (const [index, {event, entry}] of rows.entries()) {
    const baseline = rows.slice(index + 1).find(row => row.event.state === 'completed')?.event;
    if (!baseline) continue;
    const button = element('button', '', 'Compare with previous completed run');
    button.setAttribute('aria-haspopup', 'dialog');
    button.onclick = () => {
      compareRuns(groups, event.pipeline);
      $('baseline').value = baseline.partition;
      $('candidate').value = event.partition;
      $('candidate').onchange();
    };
    entry.append(button);
  }
}
