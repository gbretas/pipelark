// Runs inside the Studio module and uses its element, details, navigation and expand helpers.
function setupShortcuts() {
  const storageKey = 'pipelark.navigationKeys';
  const openTab = id => {
    if (!current || $(id).disabled) return;
    navigation(false);
    expand(false);
    $(id).click();
    $(id).focus();
  };
  const openPlan = (id, part) => {
    openTab(id);
    (cards.get(file?.uuid) ?? cards.values().next().value)?.[part].focus();
  };
  const keys = {
    p:['Pipelines', () => {
      if (compact.matches) navigation(true);
      const list = $('pipelines');
      (list.querySelector('[aria-current=true]') ?? list.querySelector('button') ?? $('search')).focus();
    }],
    g:['Graph', () => openPlan('showGraph', 'node')],
    o:['Execution order', () => openPlan('showOrder', 'step')],
    e:['Code editor', () => {
      if (!current) return;
      navigation(false);
      ($('buffer').hidden ? $('filename') : code).focus();
    }],
    r:['Run status', () => openTab('runTab')],
    l:['Events', () => openTab('logsTab')],
    h:['Run history', () => openTab('historyTab')]
  };

  const dialog = element('dialog');
  dialog.id = 'shortcutsDialog';
  dialog.setAttribute('aria-labelledby', 'shortcutsTitle');
  const title = element('h2', '', 'Keyboard shortcuts');
  title.id = 'shortcutsTitle';
  const close = element('button', 'ghost', 'Close');
  close.type = 'button';
  close.autofocus = true;
  close.onclick = () => dialog.close();
  const header = element('header', 'row spread');
  header.append(title, close);

  const enabled = element('input');
  enabled.type = 'checkbox';
  try { enabled.checked = localStorage.getItem(storageKey) === 'on'; } catch {}
  enabled.onchange = () => {
    try { localStorage.setItem(storageKey, enabled.checked ? 'on' : 'off'); } catch {}
  };
  const toggle = element('label', 'row');
  toggle.append(enabled, 'Enable single-letter navigation');
  const letters = element('dl'), always = element('dl');
  details(letters, Object.fromEntries(Object.entries(keys).map(([key, [name]]) => [name, key.toUpperCase()])));
  details(always, {
    'Search Studio':/Mac|iPhone|iPad/.test(navigator.platform) ? '⌘ K' : 'Ctrl K',
    'Search pipelines':'/ (slash)',
    'Save changes':$('shortcut').textContent,
    'Move between blocks':'Arrow keys',
    'Move a block in the graph':'Shift + arrow keys',
    'Leave the code editor':'Escape',
    'Show this help':'? (question mark)'
  });
  dialog.append(header, element('p', '', 'Shortcuts pause while you type or a dialog is open. The letter R shows run status and never starts a run.'),
    toggle, letters, element('h3', 'eyebrow', 'Always available'), always);
  dialog.querySelector('h3').style.marginTop = '20px';
  document.body.append(dialog);

  const open = () => { if (!dialog.open) dialog.showModal(); };
  const help = element('button', 'ghost'), hint = element('kbd', '', '?');
  help.id = 'shortcutHelp';
  help.type = 'button';
  help.title = 'Show keyboard shortcuts';
  help.style.cssText = 'margin:2px 0 0; justify-content:flex-start; padding:0 10px; gap:10px';
  help.setAttribute('aria-haspopup', 'dialog');
  help.setAttribute('aria-controls', dialog.id);
  help.setAttribute('aria-keyshortcuts', '?');
  hint.style.cssText = 'width:17px; text-align:center';
  hint.setAttribute('aria-hidden', 'true');
  help.append(hint, 'Keyboard shortcuts');
  help.onclick = open;
  $('openSettings').after(help);

  // Focus can move while a key is held. Repeats must not type in or press the new target.
  let pressed;
  document.addEventListener('keydown', event => {
    if (!event.repeat) pressed = event.target;
    else if (event.target !== pressed && (event.key === 'Enter' || event.key.length === 1)) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  }, true);
  document.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.isComposing || event.repeat || event.metaKey || event.ctrlKey || event.altKey) return;
    if (document.querySelector('dialog[open]') || event.target.closest('input, textarea, select, [contenteditable]')) return;
    if (event.key === '?') {
      event.preventDefault();
      open();
    } else if (enabled.checked && !event.shiftKey) {
      const shortcut = keys[event.key.toLowerCase()];
      if (!shortcut) return;
      event.preventDefault();
      shortcut[1]();
    }
  });
  return open;
}
