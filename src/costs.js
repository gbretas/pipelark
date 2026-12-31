// Runs inside the Studio module and uses its element, details and duration helpers.
function renderCosts(container, result) {
  const { measured, estimated } = result;
  const time = ms => ms == null ? null : duration(Math.round(ms));
  const money = value => value == null ? null : '≈ ' + value.toLocaleString(undefined, { maximumSignificantDigits:5 });
  const percent = value => value == null ? '' : ' · ' + value.toFixed(1) + '%';
  const title = text => container.append(element('h3', 'eyebrow', text));
  const fields = values => {
    const list = element('dl');
    details(list, values);
    container.append(list);
  };
  const lines = (heading, items) => {
    if (!items.length) return;
    title(heading);
    for (const item of items) container.append(element('p', '', item));
  };

  container.replaceChildren(element('p', '', result.runs + ' finished runs in visible history · ' +
    result.failed + ' failed · ' + result.cancelled + ' cancelled'));
  if (!result.runs) {
    lines('Limitations', result.limitations);
    return;
  }

  const usage = measured.worker_usage;
  title('Measured');
  fields({
    'Total run time':time(measured.duration.total_ms),
    'Mean run time':time(measured.duration.mean_ms),
    'Failed-run time':time(measured.failed_ms) + percent(measured.failed_pct),
    'Cancelled-run time':time(measured.cancelled_ms),
    'Extra block attempts':measured.extra_attempts ? 'At least ' + measured.extra_attempts : null,
    'Worker CPU':usage.cpu.total_ms == null ? null : time(usage.cpu.total_ms) + ' · ' + usage.cpu.samples + '/' + result.runs + ' runs',
    'CPU / run time':measured.cpu_pct == null ? null : measured.cpu_pct.toFixed(1) + '% · ' + measured.cpu_pct_runs + ' runs',
    'Peak RSS':usage.peak_rss_bytes == null ? null : (usage.peak_rss_bytes / 1048576).toFixed(1) + ' MiB'
  });

  title('Estimated');
  const projection = estimated?.projection_30d;
  if (estimated) {
    fields({
      'Visible runs':money(estimated.total),
      'Mean run':money(estimated.mean_run),
      'Failed runs':money(estimated.failed_runs),
      'Cancelled runs':money(estimated.cancelled_runs),
      '30 days at this pace':money(projection?.cost)
    });
  } else {
    container.append(element('p', 'muted', 'Enter an hourly rate and run the report again to estimate cost.'));
  }

  const key = 'pipelark.costBudget.' + result.pipeline;
  const label = element('label', '', '30-day budget, in the currency of your hourly rate');
  const budget = element('input');
  const status = element('output');
  budget.type = 'number';
  budget.min = '0';
  budget.step = 'any';
  try { budget.value = localStorage.getItem(key) || ''; } catch {}
  const compare = () => {
    const limit = budget.valueAsNumber;
    const valid = Number.isFinite(limit) && limit >= 0;
    const over = valid && projection?.cost != null && projection.cost > limit;
    status.className = over ? 'notice warn' : 'muted';
    status.textContent = !valid ? ''
      : projection?.cost == null ? 'Comparison needs an hourly rate and three measured runs spanning one day.'
        : over ? 'Projected over budget by ' + money(projection.cost - limit)
          : 'Projected within budget · ' + money(limit - projection.cost) + ' left';
    return valid;
  };
  budget.oninput = () => {
    const valid = compare();
    try {
      if (valid) localStorage.setItem(key, budget.value);
      else localStorage.removeItem(key);
    } catch {}
  };
  compare();
  label.append(budget);
  container.append(label, status);

  if (result.stages.length) {
    title('Stages by recorded time');
    const list = element('dl');
    for (const [index, stage] of result.stages.entries()) {
      const cost = money(stage.estimated_cost);
      list.append(element('dt', '', (index + 1) + '. ' + stage.block),
        element('dd', '', (time(stage.total_ms) ?? '—') + percent(stage.share_pct) + (cost ? ' · ' + cost : '')));
    }
    container.append(list);
  }
  lines('Suggestions', result.suggestions);
  lines('Limitations', result.limitations);
}
