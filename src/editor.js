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
      header { display:flex; align-items:center; justify-content:space-between; gap:8px }
      strong { font-size:15px }
      p { margin:10px 0; color:#c4cbda }
      output { display:block; margin:12px 0 }
      progress { width:100%; accent-color:#79e8be }
      #start { color:#101820; background:#79e8be; width:100% }
      #stop { color:#ffb6ae; width:100% }
      #close { box-shadow:none; border:0; padding:2px 6px; font-size:16px }
    </style>
    <section hidden id="details" aria-label="Pipelark local run">
      <header><strong></strong><button id="close" aria-label="Collapse">×</button></header>
      <p>Runs saved Python blocks locally. Save edits first. Exporters can write to external systems.</p>
      <progress hidden aria-label="Blocks completed"></progress>
      <output aria-live="polite"></output>
      <button id="start">Run saved pipeline</button>
      <button id="stop" hidden>Stop run</button>
    </section>
    <button id="toggle" aria-expanded="false" aria-controls="details">Run with Pipelark</button>`;
  const el = selector => shadow.querySelector(selector);
  const toggle = el('#toggle'), details = el('#details'), start = el('#start'), stop = el('#stop');
  const output = el('output'), progress = el('progress');
  const pipeline = () => location.pathname.match(/^\/pipelines\/([^/]+)\/edit\/?$/)?.[1];
  let current, timer, partition, sequence = 0;

  function expand(open) {
    details.hidden = !open;
    toggle.setAttribute('aria-expanded', String(open));
    if (open) follow();
  }

  function sync() {
    const id = pipeline();
    panel.hidden = !id;
    if (id !== current) {
      current = id;
      ++sequence;
      clearTimeout(timer);
      expand(false);
      toggle.textContent = 'Run with Pipelark';
      el('strong').textContent = id ? decodeURIComponent(id) : '';
      output.textContent = '';
      progress.hidden = true;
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
    start.disabled = stop.disabled = true;
    try {
      if (action) {
        const result = await fetch('/_pipelark/' + path, {
          method: 'POST', headers: { ...authHeaders(), 'X-Pipelark': action },
        });
        if (!result.ok && result.status !== 409) throw Error(await result.text());
      }
      const response = await fetch('/_pipelark/status/' + current, { headers: authHeaders() });
      if (!response.ok) throw Error(await response.text());
      const run = await response.json();
      if (request !== sequence) return;
      const active = ['running', 'stopping'].includes(run.state);
      const own = run.pipeline === decodeURIComponent(current);
      partition = run.partition;
      stop.hidden = !active || !own;
      stop.disabled = run.state !== 'running';
      start.hidden = !stop.hidden;
      start.disabled = active || run.busy;
      start.textContent = run.git_branch ? 'Run committed revision' : 'Run saved pipeline';
      el('p').textContent = run.git_branch
        ? 'Runs the local commit on ' + run.git_branch + '. Uncommitted edits are excluded. Exporters can write to external systems.'
        : 'Runs saved Python blocks locally. Save edits first. Exporters can write to external systems.';
      progress.hidden = !own;
      progress.max = run.blocks.length || 1;
      progress.value = run.state === 'completed' ? run.blocks.length : Math.max(0, run.position - 1);
      output.textContent = run.busy ? 'Another pipeline is running.' : run.message;
      if (run.revision) output.textContent += ' · ' + run.revision.slice(0, 9);
      toggle.textContent = active && own ? 'Pipelark · ' + run.position + '/' + run.blocks.length : 'Run with Pipelark';
      if (active || run.busy) timer = setTimeout(follow, 1000);
    } catch (error) {
      if (request !== sequence) return;
      output.textContent = error.message || 'Connection lost. Check the terminal before retrying.';
      stop.hidden = true;
      start.hidden = false;
      start.disabled = true;
    }
  }

  toggle.onclick = () => expand(details.hidden);
  el('#close').onclick = () => { expand(false); toggle.focus(); };
  start.onclick = () => { if (current && current === pipeline()) follow('run', 'run/' + current); };
  stop.onclick = () => {
    if (confirm('Stop the current worker? Previous writes cannot be undone.')) follow('stop', 'cancel/' + current + '/' + partition);
  };
  sync();
  document.body.append(panel);
  setInterval(sync, 500);
})();
