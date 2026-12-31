// Runs inside the Studio module. Call after setupReports() each time a plan loads.
function setupEdges() {
  if (gitMode() || recovering() || current.edit === false) return;
  const opener = element('button', 'ghost', 'Edit inputs');
  opener.onclick = () => open(current.uuid);
  $('inspectorPanel').firstElementChild.append(opener);

  async function open(pipeline) {
    const path = '/api/edges/' + segment(pipeline);
    const before = new Map(), draft = new Map(), nodes = new Map();
    const width = 156, height = 46, columnGap = 44, rowPitch = 62;
    let version, selected, saving = false, dragged = false;

    const dialog = element('dialog', 'revision-review');
    dialog.setAttribute('aria-labelledby', 'edgesTitle');
    const heading = element('h2', '', 'Edit inputs · ' + pipeline);
    heading.id = 'edgesTitle';
    const close = element('button', 'ghost', 'Close');
    const header = element('div', 'row spread');
    header.append(heading, close);
    const message = element('p', '', 'Loading…');
    message.setAttribute('role', 'status');
    const say = text => { message.textContent = text; };
    const body = element('div');
    body.hidden = true;

    const canvas = element('div');
    canvas.style.position = 'relative';
    const drawing = document.createElementNS(svgNS, 'svg');
    drawing.setAttribute('aria-hidden', 'true');
    Object.assign(drawing.style, {position:'absolute', inset:'0', width:'100%', height:'100%', overflow:'visible', pointerEvents:'none'});
    canvas.append(drawing);
    const scroller = element('div');
    scroller.tabIndex = 0;
    scroller.setAttribute('role', 'region');
    scroller.setAttribute('aria-label', 'Dependency graph');
    Object.assign(scroller.style, {overflow:'auto', maxHeight:'380px', margin:'12px 0', padding:'6px'});
    scroller.append(canvas);

    // Fixed height keeps drop targets still while the text changes.
    const hint = element('div', 'clip');
    hint.style.height = '1.5em';

    const title = element('h3');
    const inputs = element('ol');
    const label = element('label', '', 'New input');
    const picker = element('select');
    picker.style.maxWidth = '100%';
    label.append(' ', picker);
    const add = element('button', '', 'Add input');
    const adding = element('div', 'row');
    adding.style.flexWrap = 'wrap';
    adding.append(label, add);
    const omitted = element('small', 'muted');
    const review = element('ul');
    review.setAttribute('aria-label', 'Unsaved changes');
    const save = element('button', '', 'Save inputs');
    const actions = element('div', 'row actions');
    actions.append(save);
    body.append(
      element('p', '', 'Drag a block onto the block that should receive its output. With a keyboard, select the receiving block and use the controls below the graph.'),
      scroller, hint, title, inputs, adding, omitted, review,
      element('p', 'muted', 'Blocks receive inputs in this order. Update the block code when its arguments change.'),
      actions);
    dialog.append(header, message, body);

    const same = (a, b) => a.length === b.length && a.every((id, i) => id === b[i]);
    const changes = () => [...draft].filter(([id, list]) => !same(list, before.get(id)));
    // The source and its ancestors cannot also depend on the source.
    function loops(source, target) {
      const ancestors = new Set([source]);
      for (const id of ancestors) for (const parent of draft.get(id)) ancestors.add(parent);
      return ancestors.has(target);
    }
    function refusal(source, target) {
      if (draft.get(target).includes(source)) return target + ' already receives ' + source + '.';
      if (loops(source, target)) return source + ' already depends on ' + target + '. This input would create a loop.';
      return '';
    }
    function connect(source, target) {
      if (source === target) return;
      const reason = refusal(source, target);
      if (reason) return say(reason);
      draft.get(target).push(source);
      selected = target;
      say('Added ' + source + ' to ' + target + '. Not saved yet.');
      draw();
    }
    function wire(x1, y1, x2, y2, color, dashed) {
      const line = document.createElementNS(svgNS, 'path');
      const bend = columnGap / 2;
      line.setAttribute('d', 'M' + x1 + ' ' + y1 + ' C' + (x1 + bend) + ' ' + y1 + ' ' +
        (x2 - bend) + ' ' + y2 + ' ' + x2 + ' ' + y2);
      line.style.stroke = color;
      if (dashed) line.style.strokeDasharray = '5 4';
      drawing.append(line);
      return line;
    }

    function draw() {
      const levels = new Map(), filled = [];
      const level = id => {
        if (!levels.has(id)) levels.set(id, Math.max(-1, ...draft.get(id).map(level)) + 1);
        return levels.get(id);
      };
      for (const [id, node] of nodes) {
        const column = level(id);
        const row = filled[column] = (filled[column] ?? -1) + 1;
        node.x = column * (width + columnGap);
        node.y = row * rowPitch;
        const count = draft.get(id).length;
        node.count.textContent = count + (count === 1 ? ' input' : ' inputs');
        node.button.setAttribute('aria-pressed', String(id === selected));
        Object.assign(node.button.style, {
          left:node.x + 'px', top:node.y + 'px', borderColor:id === selected ? 'var(--teal)' : 'var(--line)'
        });
      }
      canvas.style.width = filled.length * (width + columnGap) - columnGap + 'px';
      canvas.style.height = Math.max(...filled) * rowPitch + height + 'px';
      drawing.replaceChildren();
      const link = (from, to, color, dashed) => {
        const start = nodes.get(from), end = nodes.get(to);
        wire(start.x + width, start.y + height / 2, end.x, end.y + height / 2, color, dashed);
      };
      review.replaceChildren();
      for (const [id, list] of draft) {
        const old = before.get(id);
        const added = list.filter(parent => !old.includes(parent));
        const removed = old.filter(parent => !list.includes(parent));
        for (const parent of list) link(parent, id, added.includes(parent) ? 'var(--teal)' : 'var(--line)');
        for (const parent of removed) link(parent, id, 'var(--red)', true);
        if (same(list, old)) continue;
        const parts = [added.length && 'add ' + added.join(', '), removed.length && 'remove ' + removed.join(', ')].filter(Boolean);
        review.append(element('li', '', id + ' · ' + (parts.join(' · ') || 'reorder to ' + list.join(', '))));
      }

      const list = draft.get(selected);
      title.textContent = 'Inputs of ' + selected;
      inputs.replaceChildren(...list.map(parent => {
        const row = element('li', '', parent + ' ');
        const remove = element('button', 'ghost', 'Remove');
        remove.setAttribute('aria-label', 'Remove ' + parent + ' from ' + selected);
        remove.onclick = () => {
          draft.set(selected, draft.get(selected).filter(id => id !== parent));
          say('Removed ' + parent + ' from ' + selected + '. Not saved yet.');
          draw();
          (picker.disabled ? nodes.get(selected).button : picker).focus();
        };
        row.append(remove);
        return row;
      }));
      if (!list.length) inputs.append(element('li', 'muted', 'No inputs'));
      const others = [...draft.keys()].filter(id => id !== selected && !list.includes(id));
      const available = others.filter(id => !loops(id, selected));
      picker.replaceChildren(...available.map(id => new Option(id, id)));
      picker.disabled = add.disabled = !available.length;
      omitted.textContent = available.length < others.length
        ? 'Blocks that depend on ' + selected + ' are not listed because they would create a loop.' : '';
      save.disabled = saving || !changes().length;
    }

    function enableConnecting(id, button) {
      button.onclick = event => {
        if (event.detail && dragged) return;
        selected = id;
        draw();
      };
      button.onpointerdown = event => {
        if (!event.isPrimary || event.button !== 0) return;
        dragged = false;
        const pointer = event.pointerId, x = event.clientX, y = event.clientY;
        const node = nodes.get(id);
        let line, over, drop;
        button.setPointerCapture(pointer);
        button.onpointermove = move => {
          if (move.pointerId !== pointer) return;
          if (!dragged && Math.hypot(move.clientX - x, move.clientY - y) < 5) return;
          dragged = true;
          const box = canvas.getBoundingClientRect();
          if (over) nodes.get(over).button.style.outline = '';
          const hit = document.elementFromPoint(move.clientX, move.clientY)?.closest('button');
          over = [...nodes].find(([other, target]) => other !== id && target.button === hit)?.[0];
          const target = nodes.get(over), reason = over ? refusal(id, over) : '';
          const color = reason ? 'var(--red)' : 'var(--teal)';
          line?.remove();
          line = wire(node.x + width, node.y + height / 2,
            target ? target.x : move.clientX - box.left,
            target ? target.y + height / 2 : move.clientY - box.top, color, Boolean(reason));
          if (target) target.button.style.outline = '2px solid ' + color;
          hint.textContent = reason || (over ? 'Release to add ' + id + ' to ' + over + '.' : '');
        };
        button.onpointerup = () => { drop = over; };
        button.onlostpointercapture = () => {
          button.onpointermove = button.onpointerup = button.onlostpointercapture = null;
          line?.remove();
          hint.textContent = '';
          if (over) nodes.get(over).button.style.outline = '';
          if (drop) connect(id, drop);
        };
      };
    }

    add.onclick = () => {
      connect(picker.value, selected);
      (picker.disabled ? nodes.get(selected).button : picker).focus();
    };
    save.onclick = async () => {
      if (dirty() || file?.saving) return say('Save or discard your code changes before saving inputs.');
      if (!canWrite()) return say('Wait until no run is active and Studio is connected.');
      saving = body.inert = close.disabled = true;
      say('Saving…');
      try {
        await api(path, 'PUT', JSON.stringify({version, upstream:Object.fromEntries(changes())}));
      } catch (error) {
        say(error.message);
        return;
      } finally {
        saving = body.inert = close.disabled = false;
        save.focus();
      }
      dialog.close();
      await loadPlan(undefined, file?.uuid);
    };

    const canClose = () => !saving && (!changes().length || confirm('Discard unsaved input changes?'));
    close.onclick = () => { if (canClose()) dialog.close(); };
    dialog.oncancel = event => { if (!canClose()) event.preventDefault(); };
    const warn = event => {
      if (!changes().length) return;
      event.preventDefault();
      event.returnValue = true;
    };
    window.addEventListener('beforeunload', warn);
    dialog.onclose = () => {
      window.removeEventListener('beforeunload', warn);
      dialog.remove();
    };
    document.body.append(dialog);
    dialog.showModal();

    try {
      const result = await api(path);
      if (!dialog.open) return;
      version = result.version;
      for (const {uuid, upstream} of result.blocks) {
        before.set(uuid, upstream);
        draft.set(uuid, [...upstream]);
        const button = element('button');
        const name = element('span', 'clip', uuid), count = element('small');
        name.style.display = count.style.display = 'block';
        button.append(name, count);
        button.title = uuid;
        Object.assign(button.style, {
          position:'absolute', display:'block', width:width + 'px', height:height + 'px',
          padding:'2px 8px', textAlign:'left', fontWeight:'400', touchAction:'none', userSelect:'none'
        });
        nodes.set(uuid, {button, count, x:0, y:0});
        enableConnecting(uuid, button);
        canvas.append(button);
      }
      selected = draft.has(file?.uuid) ? file.uuid : result.blocks[0].uuid;
      say('');
      body.hidden = false;
      draw();
    } catch (error) {
      say(error.message);
    }
  }
}
