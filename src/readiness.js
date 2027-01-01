// Embedded in Studio's migration dialog.
async function renderReadiness(host) {
  const panel = element('details');
  const summary = element('summary', '', 'Readiness · Checking…');
  summary.setAttribute('aria-live', 'polite');
  panel.append(summary, element('p', '', 'These checks do not verify output parity or authorize cutover.'));
  host.replaceChildren(panel);

  const labels = {pass:'Passed', warn:'Warning', block:'Blocker'};
  const colors = {pass:'var(--teal)', warn:'var(--amber)', block:'var(--red)'};
  try {
    const {checks, blocked} = await api('/api/readiness');
    if (typeof blocked !== 'boolean' || !Array.isArray(checks) ||
        !checks.every(row => row && typeof row.id === 'string' && typeof row.message === 'string' &&
          typeof row.status === 'string' && Object.hasOwn(labels, row.status))) {
      summary.textContent = 'Readiness · Invalid report';
      return;
    }

    const hasBlocker = blocked || checks.some(row => row.status === 'block');
    const warnings = checks.some(row => row.status === 'warn');
    summary.textContent = 'Readiness · ' + (hasBlocker ? 'Blocked' : warnings ? 'Review warnings'
      : checks.length ? 'Reported checks passed' : 'No checks reported');
    panel.open = hasBlocker || warnings;
    for (const {id, status, message} of checks) {
      const row = element('p');
      const badge = element('strong', '', labels[status]);
      badge.style.color = colors[status];
      row.append(badge, ' · ', element('code', '', id), ' — ', message);
      panel.append(row);
    }
  } catch (error) {
    const forbidden = error.status === 403 || /\b(403|forbidden)\b/i.test(error.message);
    summary.textContent = forbidden ? 'Readiness · You do not have permission to view these checks.'
      : 'Readiness · Could not load checks. Reopen this dialog to retry.';
  }
}
