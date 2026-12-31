// Runs inside the Studio module. Call from loadSchedule() after it renders the schedule. Safe to repeat.
function setupBackfill() {
  let opener = $('backfillOpen');
  if (!opener) {
    opener = element('button', '', 'Backfill');
    opener.id = 'backfillOpen';
    opener.type = 'button';
    opener.title = 'Preview scheduled minutes that never started';
    opener.setAttribute('aria-haspopup', 'dialog');
    opener.onclick = () => open(current.uuid);
    $('scheduleEdit').after(opener);
  }
  opener.hidden = opener.disabled = !current || recovering() || current.schedule === false ||
    current.run === false || !schedule?.times.length;

  function open(pipeline) {
    const iso = minute => new Date(minute * 60000).toISOString().slice(0, 16) + 'Z';
    // Server messages name Unix minutes.
    const readable = text => text
      .replace(/^Studio returned \d{3} (?:Conflict|Unprocessable Entity|Forbidden|Not Found|Service Unavailable|Internal Server Error) (?=\S)/, '')
      .replace(/\b(minute) (\d+)\b/gi, (_, word, minute) => word + ' ' + iso(minute));
    const runs = n => n + (n === 1 ? ' run' : ' runs');
    let preview, chosen = new Set(), starting = false;

    const dialog = element('dialog', 'revision-review');
    dialog.id = 'backfillDialog';
    dialog.setAttribute('aria-labelledby', 'backfillTitle');
    const style = element('style', '', `
      #backfillDialog form { display:flex; flex-wrap:wrap; align-items:end; gap:12px }
      #backfillDialog input[type=datetime-local] { display:block; margin-top:6px; padding:9px; background:var(--bg); border:1px solid var(--line) }
      #backfillDialog input[type=checkbox] { accent-color:var(--teal) }
      #backfillDialog .slots { max-height:44dvh; overflow:auto; border:1px solid var(--edge); border-radius:var(--radius) }
      #backfillDialog table { width:100%; border-collapse:collapse; font-size:12px; text-align:left }
      #backfillDialog :is(th,td) { padding:7px 10px; border-bottom:1px solid var(--edge) }
      #backfillDialog thead th { position:sticky; top:0; background:var(--panel); color:var(--muted) }
      #backfillDialog .notice { max-height:none }
      #backfillDialog details { padding:8px 0; border-bottom:1px solid var(--edge); font-size:13px }
      #backfillDialog h3 { margin-top:24px }
    `);
    const heading = element('h2', '', 'Backfill · ' + pipeline);
    heading.id = 'backfillTitle';
    heading.tabIndex = -1;
    const close = element('button', 'ghost', 'Close');
    close.type = 'button';
    const header = element('div', 'row spread');
    header.append(heading, close);
    const message = element('p');
    message.setAttribute('role', 'status');
    const say = text => { message.textContent = text; };

    const form = element('form');
    const now = Math.floor(Date.now() / 60000);
    const [from, to] = [['From (UTC)', now - 7 * 1440], ['Through (UTC)', now]].map(([name, minute]) => {
      const input = element('input'), field = element('label', '', name);
      input.type = 'datetime-local';
      input.required = true;
      input.value = iso(minute).slice(0, 16);
      field.append(input);
      form.append(field);
      return input;
    });
    from.autofocus = true;
    form.append(element('button', '', 'Preview'));

    const results = element('div');
    results.hidden = true;
    const summary = element('p');
    const body = element('tbody');
    const serverTime = element('th');
    const table = element('table'), head = element('thead'), columns = element('tr');
    columns.append(element('th', '', 'Run'), element('th', '', 'Scheduled (UTC)'), serverTime,
      element('th', '', 'Status'), element('th', '', 'Evidence'));
    for (const cell of columns.children) cell.scope = 'col';
    head.append(columns);
    table.append(element('caption', 'sr-only', 'Scheduled minutes in this interval'), head, body);
    const scroller = element('div', 'slots');
    scroller.tabIndex = 0;
    scroller.setAttribute('role', 'region');
    scroller.setAttribute('aria-label', 'Scheduled minutes');
    scroller.append(table);
    const all = element('button', 'ghost', 'Select all'), none = element('button', 'ghost', 'Select none');
    all.type = none.type = 'button';
    const picks = element('div', 'row');
    picks.append(all, none);
    const pickAll = checked => {
      for (const pick of body.querySelectorAll('input:enabled')) if (pick.checked !== checked) pick.click();
    };
    all.onclick = () => pickAll(true);
    none.onclick = () => pickAll(false);
    const older = element('p', 'muted');
    const held = element('p', 'notice', 'A scheduled start is awaiting review. Confirm that review before starting a backfill.');
    const disabled = element('p', 'notice', 'Runs are disabled on this controller. You can preview a backfill but not start it.');
    const risk = element('div', 'notice warn'), blocks = element('ul');
    const accept = element('input'), accepting = element('label', 'row');
    accept.type = 'checkbox';
    accepting.append(accept, 'I checked the destination and accept this risk');
    risk.append(element('strong', '', 'These blocks do not mention pipelark_scheduled_minute. Each run can load current data or write the same key again.'),
      blocks, accepting);
    const recheck = element('button', '', 'Check selection');
    const start = element('button', 'primary');
    recheck.type = start.type = 'button';
    const actions = element('div', 'row actions');
    actions.append(recheck, start);
    results.append(summary, picks, scroller, older, held, disabled, risk, actions);

    const refresh = element('button', 'ghost', 'Refresh');
    refresh.type = 'button';
    refresh.setAttribute('aria-label', 'Refresh recent batches');
    const recent = element('div', 'row spread'), batches = element('div');
    recent.append(element('h3', '', 'Recent batches'), refresh);
    const main = element('div');
    main.append(form, results, recent, batches);
    dialog.append(style, header,
      element('p', '', 'Find scheduled minutes that never started. A preview starts nothing. Dates are in UTC and include both ends.'),
      message, main);

    function update() {
      const same = chosen.size === preview.selected.length && preview.selected.every(minute => chosen.has(minute));
      const stale = !same || (!preview.confirm && chosen.size > 0);
      recheck.hidden = !stale;
      recheck.disabled = !chosen.size;
      start.hidden = stale;
      disabled.hidden = !inventory.runs_disabled;
      start.textContent = 'Start ' + runs(chosen.size);
      start.disabled = !preview.confirm || preview.review_minute != null || inventory.runs_disabled ||
        (preview.current_data_blocks.length > 0 && !accept.checked);
    }
    accept.onchange = update;

    function show(result) {
      preview = result;
      chosen = new Set(result.selected);
      const counts = Object.entries(result.summary).map(([status, count]) => count + ' ' + status);
      summary.textContent = [iso(result.from) + ' to ' + iso(result.to), ...counts,
        result.revision && 'commit ' + short(result.revision)].filter(Boolean).join(' · ');
      serverTime.textContent = 'Server time' + (result.zone ? ' (' + result.zone + ')' : '');
      body.replaceChildren(...result.slots.map(slot => {
        const minute = slot.scheduled_minute, row = element('tr');
        const pick = element('input'), cell = element('td'), state = element('td');
        pick.type = 'checkbox';
        pick.checked = chosen.has(minute);
        pick.disabled = !['gap', 'unverified'].includes(slot.status);
        pick.setAttribute('aria-label', 'Run ' + iso(minute) + ', ' + slot.status);
        pick.onchange = () => {
          if (pick.checked) chosen.add(minute);
          else chosen.delete(minute);
          update();
        };
        cell.append(pick);
        state.append(element('span', '', label(slot.status)));
        row.append(cell, element('td', 'mono', iso(minute)), element('td', 'mono', slot.local), state,
          element('td', 'muted', slot.evidence.join(', ') || '—'));
        return row;
      }));
      scroller.hidden = !result.slots.length;
      picks.hidden = !body.querySelector('input:enabled');
      older.hidden = !result.summary.unverified;
      older.textContent = 'Unverified minutes predate the oldest history available' +
        (result.history_since_ms == null ? '' : ' (' + iso(Math.floor(result.history_since_ms / 60000)) + ')') +
        '. They may have run. Check the destination before selecting them.';
      held.hidden = result.review_minute == null;
      risk.hidden = !result.current_data_blocks.length;
      blocks.replaceChildren(...result.current_data_blocks.map(id => element('li', 'mono', id)));
      accept.checked = false;
      results.hidden = false;
      update();
      say(!result.slots.length ? 'No scheduled minutes in this interval.'
        : !chosen.size ? 'Nothing selected. No run was started.'
        : runs(chosen.size) + ' selected. No run was started.');
    }

    const send = (input, action = 'backfills.run') =>
      api('/api/operate', 'POST', JSON.stringify({action, pipeline, input}));
    async function work(text, task) {
      const focused = document.activeElement;
      main.inert = true;
      say(text);
      try { await task(); }
      catch (error) { say(error instanceof TypeError ? 'Connection lost. Try again.' : readable(error.message)); }
      finally {
        main.inert = false;
        (focused?.offsetParent ? focused : heading).focus();
      }
    }

    form.oninput = () => { results.hidden = true; say(''); };
    form.onsubmit = event => {
      event.preventDefault();
      results.hidden = true;
      const [first, last] = [from, to].map(input => Math.floor(Date.parse(input.value + 'Z') / 60000));
      if (!(first <= last && last <= Date.now() / 60000 && last - first < 366 * 1440)) {
        return say('Choose a past interval of up to 366 days that ends after it starts.');
      }
      work('Checking the schedule and history…', async () => show(await send({from:first, to:last})));
    };
    recheck.onclick = () => work('Checking the selection…', async () =>
      show(await send({from:preview.from, to:preview.to, minutes:[...chosen]})));
    start.onclick = () => {
      if (dirty() || file?.saving) return say('Save or discard your code changes before starting.');
      starting = close.disabled = true;
      work('Starting…', async () => {
        try {
          const {batch, selected} = await send({
            from:preview.from, to:preview.to, minutes:preview.selected, confirm:preview.confirm,
            accept_current_data:preview.current_data_blocks.length > 0 && accept.checked
          });
          results.hidden = true;
          say(batch + ' accepted with ' + runs(selected.length) + '. They start one at a time, oldest first.');
        } catch (error) {
          // The outcome can be unknown, so another start needs a new check.
          preview.confirm = null;
          update();
          throw error instanceof TypeError
            ? Error('Connection lost. The batch may have started. Check recent batches before trying again.') : error;
        } finally {
          starting = close.disabled = false;
          loadBatches();
        }
      });
    };

    // Covers a list that was already loading when the stop was accepted.
    const stopping = new Set(), expanded = new Map();
    let poll, loading = false, again = false, active = false, shown;

    const stopBatch = id => work('Requesting stop…', async () => {
      clearTimeout(poll);
      try {
        await send({batch:id}, 'backfills.stop');
        stopping.add(id);
        say('Stop requested for ' + id + '. A run in progress continues. No later minute will start.');
      } finally {
        loadBatches();
      }
    });

    const retryDue = batch => batch.retry_at * 1000 <= Date.now();
    const explain = text => remoteFailures('').find(([known]) => text.includes(known));

    // Selects only the gaps this batch left. Other gaps and unverified minutes stay a manual choice.
    const previewRemaining = async minutes => {
      await work('Checking the remaining minutes…', async () => {
        results.hidden = true;
        const range = {from:Math.min(...minutes), to:Math.max(...minutes)};
        from.value = iso(range.from).slice(0, 16);
        to.value = iso(range.to).slice(0, 16);
        const found = await send(range);
        const open = found.selected.filter(minute => minutes.includes(minute));
        show(open.length === found.selected.length ? found : await send({...range, minutes:open}));
        say(open.length + ' of ' + minutes.length + ' remaining minutes selected. No run was started.' +
          (open.length < minutes.length ? ' Check the status of the others below.' : ''));
      });
      // The message and the preview are above the batch list.
      heading.focus();
    };

    function showBatch(batch, _, all) {
      const id = batch.batch, running = batch.state === 'running';
      const stopped = batch.stop_requested || stopping.has(id);
      const retrying = running && !stopped && Number.isFinite(batch.retry_at);
      const item = element('details'), line = element('summary'), state = element('span', 'status');
      item.dataset.batch = id;
      item.open = expanded.get(id) ?? running;
      item.ontoggle = () => expanded.set(id, item.open);
      badge(state, batch.state);
      const done = batch.minutes.filter(minute => minute.state === 'completed').length;
      line.append(state, ' · ' + done + ' of ' + batch.minutes.length + ' completed · started ' +
        iso(Math.floor(batch.started_ms / 60000)) + (retrying ? ' · waiting to retry' : ''));
      item.append(line);
      if (!retrying && running && !stopped && batch.retry_reason) {
        item.append(element('p', 'notice', readable(batch.retry_reason)));
      } else if (retrying) {
        const reason = batch.retry_reason || '', known = explain(reason);
        const next = retryDue(batch) ? 'The next try is due.'
          : 'Next try at ' + new Date(batch.retry_at * 1000).toLocaleTimeString([], {timeZoneName:'short'}) + '.';
        item.append(element('p', 'notice warn',
          [known?.[1] ?? readable(reason), next, known?.[2]].filter(Boolean).join(' ')));
      }
      if (running) {
        const stop = element('button', 'danger', stopped ? 'Stop requested' : 'Stop batch');
        stop.type = 'button';
        stop.disabled = stopped;
        stop.title = 'Prevent later minutes from starting. A run in progress continues.';
        stop.onclick = () => stopBatch(id);
        item.append(stop);
      }
      if (batch.accept_current_data && batch.current_data_blocks?.length) {
        item.append(element('p', 'notice warn', 'Current data risk accepted for ' + batch.current_data_blocks.join(', ')));
      }
      if (batch.reason) {
        item.append(element('p', '', readable(batch.reason)));
        const known = explain(batch.reason);
        if (known) item.append(element('p', 'muted', known[2]));
      }
      if (!running) {
        // A later batch may already have started some of them.
        const tried = new Set(all.flatMap(other => other.minutes)
          .filter(minute => minute.state !== 'not_started').map(minute => minute.scheduled_minute));
        const left = batch.minutes.map(minute => minute.scheduled_minute).filter(minute => !tried.has(minute));
        if (left.length) {
          const resume = element('button', '', 'Preview ' + left.length + ' remaining');
          resume.type = 'button';
          resume.title = 'Check which minutes are still open. This starts nothing.';
          resume.onclick = () => previewRemaining(left);
          item.append(resume);
        }
      }
      const list = element('ul');
      list.append(...batch.minutes.map(minute => element('li', 'mono',
        [iso(minute.scheduled_minute), minute.state.replaceAll('_', ' '), minute.partition].filter(Boolean).join(' · '))));
      item.append(list);
      return item;
    }

    // One request at a time. The next one is scheduled only after the last one ends.
    async function loadBatches() {
      clearTimeout(poll);
      if (!dialog.open) return;
      if (loading) { again = true; return; }
      loading = true;
      try {
        const result = await api('/api/backfill/' + segment(pipeline));
        active = result.active;
        const next = JSON.stringify([result.batches, result.batches.map(retryDue), [...stopping]]);
        if (next === shown) return;
        const focused = batches.contains(document.activeElement) && document.activeElement;
        const id = focused && focused.closest('details')?.dataset.batch;
        batches.replaceChildren(...result.batches.map(showBatch));
        if (!result.batches.length) batches.append(element('p', 'muted', 'No backfills yet.'));
        shown = next;
        if (id) {
          const item = [...batches.children].find(item => item.dataset.batch === id);
          (focused.matches('button') && item?.querySelector('button:enabled') || item?.querySelector('summary') || heading).focus();
        }
      } catch (error) {
        shown = null;
        batches.replaceChildren(element('p', 'notice', 'Recent batches unavailable. ' + error.message));
      } finally {
        loading = false;
        if (dialog.open && (again || active)) poll = setTimeout(loadBatches, again ? 0 : 5000);
        again = false;
      }
    }
    refresh.onclick = loadBatches;

    close.onclick = () => dialog.close();
    dialog.oncancel = event => { if (starting) event.preventDefault(); };
    dialog.onclose = () => { clearTimeout(poll); dialog.remove(); };
    document.body.append(dialog);
    dialog.showModal();
    loadBatches();
  }
}
