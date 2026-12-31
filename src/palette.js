// Runs inside the Studio module. It navigates and opens existing controls, so
// starting, stopping and saving always stay behind their own buttons.
function setupPalette() {
  const mac = /Mac|iPhone|iPad/.test(navigator.platform);
  const style = element('style', '', `
    #openPalette { flex:none; font-size:12px; padding:0 10px; color:var(--muted) }
    #openPalette svg { width:16px; height:16px }
    #openPalette kbd, #palette footer kbd { padding:0 5px; border:1px solid var(--line); border-radius:4px }
    #palette { width:min(620px,94vw); padding:0; margin-top:min(11dvh,96px); overflow:hidden }
    #palette header { padding:0 8px 0 16px; border-bottom:1px solid var(--edge); color:var(--teal) }
    #palette input { flex:1; min-width:0; height:54px; padding:0; border:0; outline:0; box-shadow:none; background:none; color:var(--ink); font-size:16px }
    #palette header:focus-within { box-shadow:inset 0 -2px var(--teal) }
    #palette header .icon { width:40px; min-height:40px }
    #paletteList { max-height:min(54dvh,440px); overflow:auto; overscroll-behavior:contain; padding:4px 8px 10px }
    #paletteList .heading { padding:12px 10px 5px }
    #paletteList .heading small { font-family:var(--mono); font-size:11px }
    #paletteList [role=option] { min-height:44px; padding:5px 10px; border-radius:var(--radius); cursor:pointer; color:var(--soft); scroll-margin:6px }
    #paletteList [role=option]:hover { background:var(--surface) }
    #paletteList [aria-selected=true], #paletteList [aria-selected=true]:hover { color:var(--ink); background:var(--green); box-shadow:inset 3px 0 var(--teal) }
    #paletteList .block-symbol { color:var(--muted) }
    #paletteList .block-symbol[data-kind=data_loader] { color:var(--blue) }
    #paletteList .block-symbol[data-kind=transformer] { color:var(--purple) }
    #paletteList .block-symbol[data-kind=data_exporter], #paletteList .block-symbol.issue { color:var(--amber) }
    #paletteList [role=option] .clip { flex:0 1 auto }
    #paletteList [role=option] small { flex:1 1 0; text-align:right }
    #palette footer { padding:9px 16px; border-top:1px solid var(--edge); color:var(--muted); font-size:12px; gap:16px }
    @media (max-width:960px) { #openPalette kbd { display:none } }
    @media (max-width:760px) {
      #openPalette { width:34px; padding:0 }
      #openPalette span { display:none }
      #palette { margin-top:8px }
      #paletteList { max-height:46dvh }
    }
    @media (hover:none) { #palette footer { display:none } }
    @media (forced-colors:active) { #paletteList [aria-selected=true] { outline:2px solid Highlight; outline-offset:-2px } }
  `);
  document.head.append(style);

  const opener = element('button', 'ghost');
  opener.id = 'openPalette';
  opener.type = 'button';
  opener.title = 'Search pipelines, blocks and actions';
  opener.setAttribute('aria-label', 'Search Studio');
  opener.setAttribute('aria-haspopup', 'dialog');
  opener.setAttribute('aria-keyshortcuts', mac ? 'Meta+K' : 'Control+K');
  opener.append(icon('searchIcon'), element('span', '', 'Search'), element('kbd', '', mac ? '⌘ K' : 'Ctrl K'));
  $('source').before(opener);
  $('title').tabIndex = -1;

  const dialog = element('dialog');
  dialog.id = 'palette';
  dialog.setAttribute('aria-label', 'Search Studio');
  const input = element('input');
  Object.assign(input, {type:'text', placeholder:'Search pipelines, blocks or actions', autocomplete:'off', spellcheck:false, enterKeyHint:'go'});
  input.setAttribute('autocapitalize', 'off');
  input.setAttribute('role', 'combobox');
  input.setAttribute('aria-label', 'Search pipelines, blocks or actions');
  input.setAttribute('aria-autocomplete', 'list');
  input.setAttribute('aria-controls', 'paletteList');
  const close = element('button', 'icon');
  close.type = 'button';
  close.setAttribute('aria-label', 'Close search');
  close.append(icon('close'));
  const header = element('header', 'row');
  header.append(icon('searchIcon'), input, close);
  const list = element('div');
  list.id = 'paletteList';
  list.setAttribute('role', 'listbox');
  list.setAttribute('aria-label', 'Results');
  const empty = element('div', 'center', 'No matches. Block search covers the open pipeline. Actions unavailable right now are not listed.');
  const count = element('span', 'sr-only');
  count.setAttribute('role', 'status');
  const footer = element('footer', 'row');
  footer.setAttribute('aria-hidden', 'true');
  for (const [key, text] of [['↑ ↓', 'Move'], ['↵', 'Open'], ['Esc', 'Close']]) {
    const hint = element('span');
    hint.append(element('kbd', '', key), ' ' + text);
    footer.append(hint);
  }
  dialog.append(header, list, empty, count, footer);
  document.body.append(dialog);

  // The inactive Run tab hides its schedule, but the schedule can still be opened.
  // Some controls appear only after a plan loads, so look them up on each use.
  const find = target => typeof target === 'string' ? $(target) : target();
  const available = target => {
    const control = find(target);
    return !!control && !control.disabled && !control.closest('[hidden]:not(#execution)');
  };
  const press = target => () => find(target).click();
  const view = id => () => { expand(false); $(id).click(); $(id).focus(); };
  const monitor = id => () => { $('jumpRun').click(); $(id).click(); $(id).focus({preventScroll:true}); };
  const tool = name => Array.from($('inspectorPanel').querySelectorAll(':scope > .row > button')).find(button => button.textContent === name);
  const editInputs = () => current && current.edit !== false && !gitMode() && !recovering() && tool('Edit inputs');
  // Report dialogs live inside the Run tab and cannot show while it is hidden.
  const report = (name, detail, symbol) => [() => tool(name), name, detail, symbol, () => {
    monitor('runTab')();
    tool(name).click();
  }];
  const diagnose = () => {
    monitor('runTab')();
    const panel = $('blockDiagnosis');
    panel.open = true;
    panel.querySelector('summary').focus();
  };
  const actions = [
    ['openOverview', 'Run overview', 'Live and recent runs', 'activity'],
    ['new', 'New pipeline', 'Open the creation form', 'plus'],
    ['issues', 'Review issues', 'Filter pipelines that need review', 'issue', press('settingsReview')],
    ['showGraph', 'Show graph', 'Plan view', 'flow', view('showGraph')],
    ['showOrder', 'Show order', 'Plan view', 'listIcon', view('showOrder')],
    ['jumpRun', 'Go to run controls', 'Does not start a run', 'activity', monitor('runTab')],
    ['logsTab', 'Show run events', 'Run monitor', 'listIcon', monitor('logsTab')],
    ['historyTab', 'Show history', 'Run monitor', 'historyIcon', monitor('historyTab')],
    ['blockDiagnosis', 'Diagnose selected block', 'Possible causes and next steps', 'issue', diagnose],
    [editInputs, 'Edit inputs', 'Block dependencies', 'flow'],
    report('Inspect runs', 'Durations, failures and slow blocks', 'activity'),
    report('Dry run', 'Static preview, runs no blocks', 'listIcon'),
    report('Lineage', 'Data read and written by blocks', 'flow'),
    report('Costs', 'Estimates from run history', 'historyIcon'),
    [() => $('gitPanel').querySelector(':scope > button'), 'Compare revisions', 'Selected block in Git', 'branch'],
    ['scheduleEdit', null, 'Open the schedule form', 'historyIcon'],
    ['backfillOpen', 'Backfill', 'Preview missed scheduled runs, view or stop batches', 'historyIcon'],
    ['check', 'Check sources', 'Read saved files without running blocks', 'fileIcon'],
    ['refresh', 'Reload workspace', 'Read plans again', 'refreshIcon'],
    ['openMigration', 'Migrate from Mage', 'Open the assistant', 'right'],
    ['shortcutHelp', 'Keyboard shortcuts', 'Open help', 'listIcon']
  ];
  const plain = text => text.toLowerCase().replace(/[_-]/g, ' ').trim();

  function groups() {
    const owner = current?.uuid;
    return [
      ['Pipelines', '', (inventory?.pipelines ?? []).map(p => {
        const review = p.verdict !== 'plannable' || p.findings;
        return {
          name:p.uuid, mono:true, icon:review ? 'issue' : 'flow', review,
          detail:[p.uuid === owner && 'Open now', ...(p.groups || []), review ? 'Review' : countLabel(p.executable_blocks)].filter(Boolean).join(' · '),
          run() {
            const target = inventory.pipelines.find(item => item.uuid === p.uuid);
            if (!target || (target !== current && !canLeave())) return;
            if (target !== current) selectPipeline(target);
            // The previous focus may have been in the old list or editor.
            $('title').focus();
          }
        };
      })],
      ['Blocks', owner, (plan?.blocks ?? []).map(block => {
        const kind = kinds.has(block.kind) ? block.kind : 'custom';
        return {
          name:block.uuid, mono:true, icon:kind === 'custom' ? 'fileIcon' : kind, kind,
          detail:kinds.get(kind) + (block.language ? ' · ' + block.language : ''),
          run() { if (current?.uuid === owner && cards.has(block.uuid)) inspectBlock(block.uuid); }
        };
      })],
      ['Actions', '', [
        ...actions.filter(([id]) => available(id)).map(([id, name, detail, symbol, run = press(id)]) => ({
          name:name ?? $(id).textContent, detail, icon:symbol, run() { if (available(id)) run(); }
        })),
        ...Array.from(sections, button => ({
          name:button.textContent.trim(), detail:'Settings', icon:'sliders',
          run:() => openSettings(button.getAttribute('aria-controls'))
        }))
      ]]
    ];
  }

  let results = [], selected = 0, held = false;
  function select(index) {
    list.querySelector('[aria-selected=true]')?.setAttribute('aria-selected', 'false');
    selected = index;
    const option = $('paletteOption' + index);
    if (!option) return input.removeAttribute('aria-activedescendant');
    option.setAttribute('aria-selected', 'true');
    input.setAttribute('aria-activedescendant', option.id);
    if (index) option.scrollIntoView({block:'nearest'});
    else list.scrollTop = 0;
  }
  function choose(index) {
    const item = results[index];
    if (!item) return;
    dialog.close();
    navigation(false);
    item.run();
  }
  function render() {
    const query = plain(input.value), words = query.split(/\s+/);
    const rank = item => {
      const name = plain(item.name);
      return name.startsWith(query) ? 0 : name.includes(query) ? 1 : 2;
    };
    const found = groups().map(([title, note, items]) => {
      const matches = items.filter(item => {
        const text = plain(item.name + ' ' + item.detail);
        return words.every(word => text.includes(word));
      }).sort((a, b) => rank(a) - rank(b));
      const shown = title === 'Actions' ? matches : matches.slice(0, query ? 50 : 6);
      return {title, note, shown, total:matches.length};
    }).filter(group => group.total).sort((a, b) => rank(a.shown[0]) - rank(b.shown[0]));

    results = [];
    list.replaceChildren(...found.map(({title, note, shown, total}) => {
      const group = element('div'), heading = element('div', 'row spread heading');
      const cut = shown.length < total ? shown.length + ' of ' + total : '';
      group.setAttribute('role', 'group');
      group.setAttribute('aria-label', note ? title + ' in ' + note : title);
      heading.setAttribute('aria-hidden', 'true');
      heading.append(element('span', 'eyebrow', title), element('small', 'clip', [note, cut].filter(Boolean).join(' · ')));
      group.append(heading);
      for (const item of shown) {
        const index = results.push(item) - 1;
        const option = element('div', 'row'), symbol = element('span', 'block-symbol' + (item.review ? ' issue' : ''));
        option.id = 'paletteOption' + index;
        option.setAttribute('role', 'option');
        option.setAttribute('aria-selected', 'false');
        option.title = item.name;
        if (item.kind) symbol.dataset.kind = item.kind;
        symbol.append(icon(item.icon));
        option.append(symbol, element('span', item.mono ? 'clip mono' : 'clip', item.name), element('small', 'clip', item.detail));
        option.onclick = () => choose(index);
        group.append(option);
      }
      return group;
    }));
    empty.hidden = !!results.length;
    list.hidden = !results.length;
    input.setAttribute('aria-expanded', String(!!results.length));
    count.textContent = results.length + (results.length === 1 ? ' result' : ' results');
    select(0);
  }

  function open() {
    if (document.querySelector('dialog[open]')) return;
    input.value = '';
    dialog.showModal();
    render();
    input.focus();
  }
  opener.onclick = open;
  close.onclick = () => dialog.close();
  dialog.onclick = event => { if (event.target === dialog) dialog.close(); };
  input.oninput = render;
  input.onkeydown = event => {
    if (event.isComposing || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    const step = {ArrowDown:1, ArrowUp:-1}[event.key];
    if (step && results.length) {
      event.preventDefault();
      select((selected + step + results.length) % results.length);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      if (event.repeat) return;
      held = true;
      choose(selected);
    }
  };
  document.addEventListener('keydown', event => {
    // Closing restores focus, possibly to Run. A held Enter must not press it.
    if (held && event.key === 'Enter') {
      if (event.repeat) {
        event.preventDefault();
        event.stopImmediatePropagation();
      } else held = false;
      return;
    }
    const modifier = mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
    if (!modifier || event.altKey || event.shiftKey || event.key.toLowerCase() !== 'k') return;
    if (!dialog.open && document.querySelector('dialog[open]')) return;
    event.preventDefault();
    if (event.repeat) return;
    if (dialog.open) dialog.close();
    else open();
  }, true);
}
