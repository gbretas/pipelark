(() => {
  const panel = document.createElement('div');
  const shadow = panel.attachShadow({ mode: 'closed' });
  shadow.innerHTML = `
    <style>
      :host { position:fixed; bottom:32px; right:20px; z-index:9999; font:13px/1.45 system-ui; color:#eef1f8 }
      :host([hidden]), [hidden], output:empty { display:none }
      section, button { background:#181b23; border:1px solid #414857; border-radius:10px;
        box-shadow:0 4px 18px #0003; color:inherit; font:inherit }
      button { cursor:pointer; font-weight:600; padding:8px 12px }
      button:hover { background:#2b3040 }
      button:disabled { opacity:.55; cursor:wait }
      button:focus-visible { outline:2px solid #9cd9ff }
      #toggle { float:right }
      #toggle::before { content:'▶'; color:#79e8be; margin-right:9px }
      section { padding:16px; width:min(310px,75vw); margin-bottom:8px; overflow-wrap:anywhere }
      section { max-height:calc(100vh - 145px); overflow:auto }
      section:focus { outline:none }
      details { margin-bottom:12px }
      summary { cursor:pointer }
      textarea { box-sizing:border-box; width:100%; min-height:72px; resize:vertical; margin:8px 0 2px;
        background:#10141c; border:1px solid #414857; border-radius:6px; color:inherit;
        padding:8px; font:12px/1.5 ui-monospace,monospace }
      textarea:focus-visible { outline:2px solid #9cd9ff }
      details small { color:#b1bbca }
      header { display:flex; align-items:center; justify-content:space-between; gap:8px }
      strong { font-size:15px }
      p { margin:10px 0; color:#c4cbda }
      #source { padding:10px; background:#10141c; border-radius:6px; margin-top:12px }
      #refresh { float:right; padding:3px 7px; font-size:11px; box-shadow:none }
      #branch { font:12px/1.5 ui-monospace,monospace; color:#79e8be }
      #pinned { color:#9cd9ff; font:12px/1.5 ui-monospace,monospace }
      #checked { display:block; color:#b1bbca; margin-top:3px }
      #warning { color:#ffce84; margin-top:5px }
      #warning:empty { display:none }
      output { display:block; margin:12px 0 }
      progress { width:100%; accent-color:#79e8be }
      ol { margin:8px 0; padding:0; max-height:180px; overflow:auto }
      li { display:flex; justify-content:space-between; gap:10px; padding:5px 0; border-top:1px solid #303643 }
      li button { padding:0; border:0; background:none; box-shadow:none; text-align:left; font:12px/1.5 ui-monospace,monospace }
      li button:hover { background:none; text-decoration:underline }
      li small { flex:none; color:#b1bbca; text-align:right; font-variant-numeric:tabular-nums }
      #events { white-space:pre-wrap; overflow-wrap:anywhere; font:12px/1.5 ui-monospace,monospace; color:#c4cbda }
      li[data-state="Done"] small { color:#79e8be }
      li[data-state="Running"] small { color:#9cd9ff }
      li[data-state="Failed"] small, li[data-state="Cancelled"] small { color:#ffb6ae }
      #start { color:#101820; background:#79e8be; width:100% }
      #stop { color:#ffb6ae; width:100% }
      #close { box-shadow:none; border:0; padding:2px 6px; font-size:16px }
    </style>
    <section hidden id="details" tabindex="-1" aria-label="Pipelark local run">
      <header><strong></strong><button id="close" aria-label="Collapse" title="Collapse (Esc)">×</button></header>
      <div id="source" hidden>
        <button id="refresh" title="Reload the latest sync status">Refresh</button>
        <div id="branch"></div><small id="checked"></small>
        <div id="pinned"></div>
        <div id="warning" role="status"></div>
      </div>
      <p>Runs saved Python blocks locally. Save edits first. Exporters can write to external systems.</p>
      <details id="options">
        <summary>Run variables</summary>
        <textarea aria-label="Run variables as JSON" aria-describedby="hint" spellcheck="false"
          autocomplete="off" placeholder='{"ds":"2026-01-31"}'></textarea>
        <small id="hint">Optional JSON object for this run only. Keep credentials out.</small>
      </details>
      <progress hidden aria-label="Blocks completed"></progress>
      <output aria-live="polite"></output>
      <details id="steps" hidden>
        <summary></summary>
        <ol aria-label="Block status and elapsed time" tabindex="0"></ol>
        <div id="events" role="log" aria-label="Recent run events"></div>
      </details>
      <button id="start">Run saved pipeline</button>
      <button id="stop" hidden>Stop run</button>
    </section>
    <button id="toggle" aria-expanded="false" aria-controls="details">Run with Pipelark</button>`;
  const el = selector => shadow.querySelector(selector);
  const toggle = el('#toggle'), details = el('#details'), start = el('#start'), stop = el('#stop');
  const output = el('output'), progress = el('progress');
  const steps = el('#steps');

  // Selects a line, or only focuses the block when line is omitted. Never edits or saves.
  function revealLine(block, line) {
    const header = Array.from(document.querySelectorAll('.code-block-header-sticky')).find(node =>
      Array.from(node.querySelectorAll('*')).some(child => !child.childElementCount && child.textContent === block));
    // The first editor beside the header holds the block. A later one holds its callback.
    const node = header?.parentElement.querySelector('.monaco-editor');
    const editor = node && window.monaco?.editor.getEditors().find(item => item.getDomNode() === node);
    const model = editor?.getModel();
    if (!model || (line !== undefined && !(Number.isInteger(line) && line > 0 && line <= model.getLineCount()))) return false;
    // Mage blurs the editor of a block that is not selected.
    header.click();
    if (line) editor.setSelection({
      startLineNumber:line, startColumn:1, endLineNumber:line, endColumn:model.getLineMaxColumn(line),
    });
    editor.focus();
    // The editor grows with its content, so the page has to scroll instead.
    const mark = document.createElement('div');
    mark.style.cssText = 'position:absolute;height:1px;top:' + (editor.getTopForLineNumber(line || 1) - editor.getScrollTop()) + 'px';
    node.append(mark);
    mark.scrollIntoView({ block:'center' });
    mark.remove();
    return true;
  }
  window.pipelark = { revealLine };

  function showSteps(run, active) {
    steps.hidden = !run.blocks.length;
    if (steps.hidden) return;
    if (steps.dataset.partition !== run.partition) {
      steps.dataset.partition = run.partition;
      steps.open = true;
      el('#events').replaceChildren();
      el('ol').replaceChildren(...run.blocks.map(name => {
        const row = document.createElement('li');
        const label = document.createElement('button');
        label.textContent = name;
        label.onclick = () => {
          const line = Number(row.dataset.line) || undefined;
          if (!revealLine(name, line)) output.textContent = line
            ? 'Cannot show line ' + line + ' of ' + name + '. Expand the block or check whether the code changed.'
            : 'Cannot show ' + name + '. Expand the block in the editor first.';
        };
        row.append(label, document.createElement('small'));
        return row;
      }));
    }
    el('#steps summary').textContent = (active ? 'Live log' : 'Run log') + ' · ' + run.completed + ' of ' + run.blocks.length + ' complete';
    Array.from(el('ol').children).forEach((row, i) => {
      const count = run.attempts[i];
      let state = active || run.state === 'unknown' ? 'Waiting' : 'Skipped';
      if (i < run.completed) state = 'Done';
      else if (count) state = run.state[0].toUpperCase() + run.state.slice(1);
      row.dataset.state = state;
      const line = state === 'Failed' && run.error_line || '';
      row.dataset.line = line;
      row.firstChild.title = line ? 'Go to line ' + line : 'Go to block';
      const ms = run.stage_ms?.[i];
      const time = ms == null ? '' : ms < 1000 ? ms + ' ms' : (ms / 1000).toFixed(2) + ' s';
      row.lastChild.textContent = state + (line ? ' · line ' + line : '') + (count > 1 ? ' · ×' + count : '') + (time ? ' · ' + time : '');
    });
    const events = el('#events');
    const lines = run.logs?.slice(-4).map(e => [e.block,e.message].filter(Boolean).join(' · ')).join('\n');
    const progress = run.progress_ms && active ? 'Last progress · ' + new Date(run.progress_ms).toLocaleTimeString() : '';
    const message = [lines, progress, run.stalled && 'No recent progress. Check the worker.'].filter(Boolean).join('\n');
    if (events.textContent !== message) events.textContent = message;
  }
  const variables = el('textarea');
  const pipeline = () => location.pathname.match(/^\/pipelines\/([^/]+)\/edit\/?$/)?.[1];
  const drafts = new Map();
  let current, timer, partition, revision, sequence = 0;

  function expand(open) {
    details.hidden = !open;
    toggle.setAttribute('aria-expanded', String(open));
    if (open) {
      start.disabled = stop.disabled = true;
      follow();
    }
  }

  function sync() {
    const id = pipeline();
    panel.hidden = !id;
    if (id !== current) {
      if (current) drafts.set(current, variables.value);
      current = id;
      revision = undefined;
      variables.value = drafts.get(id) || '';
      el('#options').open = !!variables.value;
      stop.hidden = true;
      start.hidden = false;
      el('#source').hidden = true;
      ++sequence;
      clearTimeout(timer);
      expand(false);
      toggle.textContent = 'Run with Pipelark';
      el('strong').textContent = id ? decodeURIComponent(id) : '';
      output.textContent = '';
      progress.hidden = steps.hidden = true;
    }
  }

  function authHeaders() {
    try {
      const raw = document.cookie.split('; ').find(item => item.startsWith('oauth_token='));
      const encoded = decodeURIComponent(raw.slice('oauth_token='.length)).split('.')[1];
      const { token } = JSON.parse(atob(encoded.replace(/-/g, '+').replace(/_/g, '/')));
      return token ? { Authorization: 'Bearer ' + token } : {};
    } catch {
      return {};
    }
  }

  async function follow(action, path) {
    const request = ++sequence;
    clearTimeout(timer);
    try {
      let notice = '';
      if (action) {
        // Disabling the focused button would send later keys to Mage's shortcuts.
        if (shadow.activeElement) details.focus();
        variables.disabled = el('#refresh').disabled = start.disabled = stop.disabled = true;
        const headers = { ...authHeaders(), 'X-Pipelark': action };
        if (action === 'run' && revision) headers['X-Pipelark-Revision'] = revision;
        const body = action === 'run' ? variables.value.trim() || '{}' : undefined;
        if (body) headers['Content-Type'] = 'application/json';
        const result = await fetch('/_pipelark/' + path, {
          method: 'POST', headers, body,
        });
        if (request !== sequence) return;
        if (result.ok && action === 'run') {
          variables.value = '';
          el('#options').open = false;
        }
        if (result.status === 412) notice = await result.text();
        else if (!result.ok && result.status !== 409) throw Error(await result.text());
        if (request !== sequence) return;
      }
      const response = await fetch('/_pipelark/status/' + current, { headers: authHeaders() });
      if (!response.ok) {
        if (response.status >= 500 && !details.hidden) timer = setTimeout(follow, 5000);
        throw Error(await response.text() || 'Cannot read run status.');
      }
      const run = await response.json();
      if (request !== sequence) return;
      const active = ['running', 'stopping'].includes(run.state);
      const own = run.pipeline === decodeURIComponent(current);
      el('#options').hidden = active;
      partition = run.partition;
      stop.hidden = !active || !own;
      stop.disabled = run.state !== 'running';
      start.hidden = !stop.hidden;
      const available = run.sync.revision;
      if (!revision) revision = available;
      const changed = available && revision && available !== revision;
      el('#source').hidden = !run.git_branch;
      if (run.git_branch) {
        el('#branch').textContent = run.git_branch + (available ? ' · ' + available.slice(0, 9) : '');
        el('#branch').title = available || '';
        el('#pinned').textContent = run.revision
          ? (active ? 'Running ' : 'Last run ') + run.revision.slice(0, 9) : '';
        el('#pinned').title = run.revision || '';
        el('#checked').textContent = run.sync.checking ? 'Checking origin…' : run.sync.checked_at
          ? 'Checked ' + new Date(run.sync.checked_at * 1000).toLocaleTimeString()
          : 'Waiting for first sync…';
        el('#refresh').textContent = changed ? 'Use ' + available.slice(0, 9) : 'Refresh';
        el('#refresh').title = changed ? 'Select this revision for the next run' : 'Refresh status';
        el('#warning').textContent = [run.sync.error, changed && 'Review the new commit before running.']
          .filter(Boolean).join(' ');
      }
      start.disabled = active || run.busy || !!changed || (run.git_branch && !available);
      start.textContent = run.git_branch
        ? (changed ? 'Revision changed' : available ? 'Run ' + available.slice(0, 9) : 'No synchronized commit')
        : 'Run saved pipeline';
      el('p').textContent = run.git_branch
        ? 'Runs the last synchronized commit. Uncommitted edits are excluded. Exporters can write to external systems.'
        : 'Runs saved Python blocks locally. Save edits first. Exporters can write to external systems.';
      progress.hidden = !own;
      progress.max = run.blocks.length || 1;
      progress.value = run.completed;
      if (own) showSteps(run, active);
      else steps.hidden = true;
      output.textContent = run.busy ? 'Another pipeline is running.' : run.message;
      if (notice) output.textContent = notice;
      toggle.textContent = active && own ? 'Pipelark · ' + run.completed + '/' + run.blocks.length : 'Run with Pipelark';
      if (active || run.busy) timer = setTimeout(follow, 1000);
      else if (!details.hidden && run.git_branch) timer = setTimeout(follow, 5000);
    } catch (error) {
      if (request !== sequence) return;
      if (error instanceof TypeError && !details.hidden) {
        output.textContent = 'Connection lost. Checking status again in 5 seconds.';
        timer = setTimeout(follow, 5000);
      } else {
        output.textContent = error.message || 'Cannot read run status. Reopen the panel to refresh.';
      }
      stop.hidden = true;
      start.hidden = false;
      start.disabled = true;
    } finally {
      if (request === sequence) variables.disabled = el('#refresh').disabled = false;
    }
  }

  el('#refresh').onclick = () => {
    const shown = el('#branch').title;
    if (shown) revision = shown;
    follow();
  };
  // Mage listens on window and cannot see that the target is a text field: typing "dd" deletes a block.
  shadow.addEventListener('keydown', event => {
    const shared = (event.metaKey || event.ctrlKey) && /^(meta|control|[sr.])$/i.test(event.key);
    if (!shared) event.stopPropagation();
    if (event.key === 'Escape' && !event.isComposing && !details.hidden) {
      expand(false);
      toggle.focus();
    }
  });
  toggle.onclick = () => expand(details.hidden);
  el('#close').onclick = () => { expand(false); toggle.focus(); };
  start.onclick = () => {
    if (!current || current !== pipeline()) return;
    try {
      const values = JSON.parse(variables.value.trim() || '{}');
      if (!values || typeof values !== 'object' || Array.isArray(values)) throw Error();
      if ('execution_partition' in values || 'retry' in values || 'pipelark_scheduled_minute' in values) {
        output.textContent = 'Remove execution_partition, retry and pipelark_scheduled_minute. Pipelark assigns these fields.';
        return;
      }
    } catch {
      output.textContent = 'Enter a JSON object or clear the field.';
      el('#options').open = true;
      variables.focus();
      return;
    }
    follow('run', 'run/' + current);
  };
  stop.onclick = () => {
    if (confirm('Stop the current worker? Previous writes cannot be undone.')) follow('stop', 'cancel/' + current + '/' + partition);
  };
  sync();
  document.body.append(panel);
  setInterval(sync, 500);
})();
