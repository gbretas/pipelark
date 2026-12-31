// Runs inside the Studio module and uses its element, svgNS, kinds, cards, file, canLeave and openBlock.
function renderLineage(container, result) {
  const entries = [
    ...result.blocks.map(row => ({type:'Block', name:row.uuid, node:'b:' + row.uuid, row})),
    ...result.tables.map(row => ({type:'Table', name:row.name, node:'t:' + row.name, row})),
    ...result.columns.map(row => ({type:'Column', name:row.table + '.' + row.name, node:'t:' + row.table, row}))
  ];
  const positions = new Map(entries.map((entry, index) => [entry.type + ' ' + entry.name, index]));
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
    button.onclick = () => visit(index);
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

  const back = element('button', 'ghost');
  const open = element('button', '', 'Open in editor');
  const controls = element('div', 'row');
  controls.style.flexWrap = 'wrap';
  controls.setAttribute('aria-live', 'off');
  controls.append(picker, back, open);
  const headline = element('h3');
  headline.tabIndex = -1;
  const gaps = element('p', 'notice warn');
  const filter = element('input');
  filter.type = 'search';
  filter.placeholder = 'Filter items to review';
  filter.setAttribute('aria-label', filter.placeholder);
  const review = element('div'), facts = element('div');
  review.setAttribute('aria-live', 'off');
  facts.setAttribute('aria-live', 'off');
  Object.assign(review.style, {maxHeight:'44dvh', overflow:'auto', margin:'12px 0'});

  const trail = [];
  let current = 0;
  function visit(index) {
    if (index === current) return;
    trail.push(current);
    show(index);
  }
  back.onclick = () => { show(trail.pop()); headline.focus(); };
  open.onclick = () => {
    if (!canLeave()) return;
    container.closest('dialog').close();
    openBlock(entries[current].name);
  };
  picker.onchange = () => { trail.length = 0; show(Number(picker.value)); };
  filter.oninput = () => {
    const query = filter.value.trim().toLowerCase();
    for (const item of review.querySelectorAll('li')) item.hidden = !item.textContent.toLowerCase().includes(query);
  };

  const count = (list, noun) => list.length + ' ' + noun + (list.length === 1 ? '' : 's');
  const brief = list => list.length > 4 ? list.slice(0, 3).join(', ') + ' and ' + (list.length - 3) + ' more' : list.join(', ');
  const uses = list => list.map(use => use.table + (use.columns ? ' (' + use.columns.join(', ') + ')' : ' (all columns)'));
  function line(name, values, empty = 'None declared') {
    const text = element('p');
    text.append(element('strong', '', name + ' · '), values.length ? values.join(', ') : empty);
    facts.append(text);
  }
  function list(type, names, reason) {
    if (!names.length) return;
    const items = element('ul');
    Object.assign(items.style, {listStyle:'none', margin:'8px 0 16px', padding:'0'});
    for (const name of names) {
      const item = element('li'), button = element('button', 'ghost', name);
      item.style.padding = '4px 0';
      Object.assign(button.style, {padding:'0 8px', whiteSpace:'normal', textAlign:'left', color:'var(--teal)'});
      button.title = 'Trace ' + name;
      button.onclick = () => { visit(positions.get(type + ' ' + name)); headline.focus(); };
      item.append(button, element('small', '', reason(name)));
      items.append(item);
    }
    review.append(element('strong', '', type + 's to review · ' + names.length), items);
  }

  function show(index) {
    current = index;
    picker.value = index;
    const {type, name, node:selected, row} = entries[index];
    const {blocks, tables, columns = []} = row.impact;
    const affected = new Set([...blocks.map(id => 'b:' + id), ...tables.map(id => 't:' + id)]);
    // A changed column only reaches the blocks that use it, not every reader of its table.
    const carries = (from, to) => affected.has(from) ||
      (from === selected && (type !== 'Column' || row.readers.includes(to.slice(2))));

    for (const [key, node] of nodes) {
      const chosen = key === selected, hit = affected.has(key);
      node.button.setAttribute('aria-pressed', String(chosen));
      node.button.style.borderColor = chosen ? 'var(--teal)' : hit ? 'var(--amber)' : 'var(--line)';
      node.status.textContent = node.type + (chosen ? ' · Selected' : hit ? ' · Affected' : '');
    }
    for (const {from, to, path} of edges) {
      path.style.stroke = affected.has(to) && carries(from, to) ? 'var(--amber)' : 'var(--line)';
    }
    const {x, y} = nodes.get(selected);
    if (x < scroller.scrollLeft || x + width > scroller.scrollLeft + scroller.clientWidth) {
      scroller.scrollLeft = x - (scroller.clientWidth - width) / 2;
    }
    if (y < scroller.scrollTop || y + height > scroller.scrollTop + scroller.clientHeight) {
      scroller.scrollTop = y - (scroller.clientHeight - height) / 2;
    }

    back.hidden = !trail.length;
    if (trail.length) back.textContent = 'Back to ' + entries[trail.at(-1)].name;
    open.hidden = type !== 'Block' || !cards.has(name) || file?.uuid === name;
    const found = [
      blocks.length && count(blocks, 'block'), tables.length && count(tables, 'table'),
      columns.length && count(columns, 'derived column')
    ].filter(Boolean);
    headline.textContent = type + ' ' + name + ' · ' + (found.length
      ? found.join(', ') + ' to review before you publish'
      : 'No impact found in this pipeline. This does not prove the change is safe.');

    const onPath = result.undeclared_blocks.filter(id => 'b:' + id === selected || affected.has('b:' + id));
    const others = result.undeclared_blocks.length - onPath.length;
    gaps.textContent = [
      onPath.length && 'Impact is incomplete. Tables are unknown for ' + brief(onPath) + '.',
      others && others + (others === 1 ? ' other block has' : ' other blocks have') +
        ' no declared lineage and could use the same tables.'
    ].filter(Boolean).join(' ');

    review.replaceChildren();
    list('Block', blocks, id => {
      const block = entries[positions.get('Block ' + id)].row;
      const parents = block.upstream.filter(parent => carries('b:' + parent, 'b:' + id));
      const reads = block.reads.filter(use => carries('t:' + use.table, 'b:' + id));
      const reasons = [parents.length && 'After ' + brief(parents), reads.length && 'Reads ' + brief(uses(reads))].filter(Boolean);
      return [kinds.get(block.kind) ?? 'Custom', ...(reasons.length ? reasons : ['Derives columns from an affected table'])].join(' · ');
    });
    list('Table', tables, id => 'Written by ' +
      brief(entries[positions.get('Table ' + id)].row.writers.filter(writer => carries('b:' + writer, 't:' + id))));
    list('Column', columns, id => 'Derived from ' + brief(entries[positions.get('Column ' + id)].row.sources));
    review.scrollTop = 0;
    review.hidden = !found.length;
    filter.value = '';
    filter.hidden = blocks.length + tables.length + columns.length <= 8;

    facts.replaceChildren();
    if (type === 'Block') {
      line('Reads', uses(row.reads));
      line('Writes', uses(row.writes));
    } else {
      line('Written by', row.writers);
      if (type === 'Column') line('Derived from', row.sources);
      else line('Columns', result.columns.filter(column => column.table === name).map(column => column.name));
    }
  }

  const notes = element('div');
  if (result.undeclared_blocks.length) {
    notes.append(element('p', '', 'No lineage declared for ' + result.undeclared_blocks.join(', ') + '. Impact can be incomplete.'));
  }
  if (result.unresolved_sources.length) {
    notes.append(element('p', '', 'No block declares reading or writing ' + result.unresolved_sources.join(', ') + '. Check these source names.'));
  }
  for (const text of result.limitations) notes.append(element('p', 'muted', text));
  container.replaceChildren(controls, headline, gaps, filter, review, scroller, facts, notes);
  // Start from the block being edited, since that is the change about to be published.
  show(positions.get('Block ' + file?.uuid) ?? 0);
}
