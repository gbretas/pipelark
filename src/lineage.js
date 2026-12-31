// Runs inside the Studio module, which provides element() and svgNS.
function renderLineage(container, result) {
  const entries = [
    ...result.blocks.map(row => ({type:'Block', name:row.uuid, node:'b:' + row.uuid, row})),
    ...result.tables.map(row => ({type:'Table', name:row.name, node:'t:' + row.name, row})),
    ...result.columns.map(row => ({type:'Column', name:row.table + '.' + row.name, node:'t:' + row.table, row}))
  ];
  const levels = new Map(result.blocks.map(row => [row.uuid, row.level]));
  const nodes = new Map(), edges = [], filled = [];
  const width = 156, height = 46, columnGap = 44, rowPitch = 72;

  const picker = element('select');
  picker.setAttribute('aria-label', 'Block, table or column to change');
  picker.style.maxWidth = '100%';
  for (const type of ['Block', 'Table', 'Column']) {
    const group = element('optgroup');
    group.label = type + 's';
    entries.forEach((entry, index) => {
      if (entry.type === type) group.append(new Option(entry.name, index));
    });
    if (group.childElementCount) picker.append(group);
  }

  const canvas = element('div');
  canvas.style.position = 'relative';
  const drawing = document.createElementNS(svgNS, 'svg');
  drawing.setAttribute('aria-hidden', 'true');
  Object.assign(drawing.style, {position:'absolute', inset:'0', width:'100%', height:'100%'});
  canvas.append(drawing);
  const scroller = element('div');
  scroller.tabIndex = 0;
  scroller.setAttribute('role', 'region');
  scroller.setAttribute('aria-live', 'off');
  scroller.setAttribute('aria-label', 'Lineage graph');
  Object.assign(scroller.style, {overflow:'auto', maxHeight:'420px', margin:'12px 0', padding:'4px'});
  scroller.append(canvas);

  // Blocks use even columns. Tables sit between their writers and readers.
  function place(entry, column, index) {
    const row = filled[column] = (filled[column] ?? -1) + 1;
    const button = element('button');
    const status = element('small');
    const name = element('span', 'clip', entry.name);
    name.style.display = status.style.display = 'block';
    button.append(name, status);
    button.title = entry.type + ' · ' + entry.name;
    const x = column * (width + columnGap), y = row * rowPitch + (column % 2 ? rowPitch / 2 : 0);
    Object.assign(button.style, {
      position:'absolute', display:'block', left:x + 'px', top:y + 'px', width:width + 'px',
      height:height + 'px', padding:'2px 8px', textAlign:'left', fontWeight:'400',
      borderStyle:entry.type === 'Table' ? 'dashed' : 'solid'
    });
    button.onclick = () => { picker.value = index; show(); };
    canvas.append(button);
    nodes.set(entry.node, {button, status, type:entry.type, x, y});
  }
  entries.forEach((entry, index) => {
    if (entry.type === 'Block') return place(entry, entry.row.level * 2, index);
    if (entry.type !== 'Table') return;
    const {writers, readers} = entry.row;
    const column = writers.length ? Math.min(...writers.map(id => levels.get(id))) * 2 + 1
      : readers.length ? Math.min(...readers.map(id => levels.get(id))) * 2 - 1 : 1;
    place(entry, column, index);
  });
  const left = Math.min(...[...nodes.values()].map(node => node.x));
  for (const node of nodes.values()) {
    node.x -= left;
    node.button.style.left = node.x + 'px';
  }
  canvas.style.width = Math.max(...[...nodes.values()].map(node => node.x)) + width + 'px';
  canvas.style.height = Math.max(...[...nodes.values()].map(node => node.y)) + height + 'px';

  function connect(from, to) {
    const start = nodes.get(from), end = nodes.get(to);
    const x1 = start.x + width, y1 = start.y + height / 2, y2 = end.y + height / 2;
    const path = document.createElementNS(svgNS, 'path');
    const bend = columnGap / 2;
    path.setAttribute('d', 'M' + x1 + ' ' + y1 + ' C' + (x1 + bend) + ' ' + y1 + ' ' +
      (end.x - bend) + ' ' + y2 + ' ' + end.x + ' ' + y2);
    drawing.append(path);
    edges.push({from, to, path});
  }
  for (const block of result.blocks) {
    for (const parent of block.upstream) connect('b:' + parent, 'b:' + block.uuid);
    for (const use of block.reads) connect('t:' + use.table, 'b:' + block.uuid);
    for (const use of block.writes) connect('b:' + block.uuid, 't:' + use.table);
  }

  const facts = element('div');
  function line(name, values, empty = 'None declared') {
    const text = element('p');
    text.append(element('strong', '', name + ' · '), values.length ? values.join(', ') : empty);
    facts.append(text);
  }
  const uses = list => list.map(use => use.table + (use.columns ? ' (' + use.columns.join(', ') + ')' : ' (all columns)'));
  function show() {
    const {type, name, node:selected, row} = entries[picker.value];
    const affected = new Set([
      ...row.impact.blocks.map(id => 'b:' + id), ...row.impact.tables.map(id => 't:' + id)
    ]);
    for (const [key, node] of nodes) {
      const chosen = key === selected, hit = affected.has(key);
      node.button.setAttribute('aria-pressed', String(chosen));
      node.button.style.borderColor = chosen ? 'var(--teal)' : hit ? 'var(--amber)' : 'var(--line)';
      node.status.textContent = node.type + (chosen ? ' · Selected' : hit ? ' · Affected' : '');
    }
    for (const {from, to, path} of edges) {
      const hit = (from === selected || affected.has(from)) && affected.has(to);
      path.style.stroke = hit ? 'var(--amber)' : 'var(--line)';
    }
    facts.replaceChildren(element('strong', '', type + ' ' + name));
    if (type === 'Block') {
      line('Reads', uses(row.reads));
      line('Writes', uses(row.writes));
    } else {
      line('Written by', row.writers);
      line('Read by', row.readers);
      if (type === 'Column') line('Derived from', row.sources);
      else line('Columns', result.columns.filter(column => column.table === name).map(column => column.name));
    }
    line('Blocks to review', row.impact.blocks, 'None found');
    line('Tables to review', row.impact.tables, 'None found');
    if (type === 'Column') line('Derived columns', row.impact.columns, 'None declared');
  }
  picker.onchange = show;

  const notes = element('div');
  if (result.undeclared_blocks.length) {
    notes.append(element('p', '', 'No lineage declared for ' + result.undeclared_blocks.join(', ') + '. Impact can be incomplete.'));
  }
  if (result.unresolved_sources.length) {
    notes.append(element('p', '', 'No block declares reading or writing ' + result.unresolved_sources.join(', ') + '. Check these source names.'));
  }
  for (const text of result.limitations) notes.append(element('p', 'muted', text));
  container.replaceChildren(picker, scroller, facts, notes);
  show();
}
