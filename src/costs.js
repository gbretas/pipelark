// Runs inside the Studio module and uses its element, details and duration helpers.
function renderCosts(container, result) {
  const { measured, estimated } = result;
  const time = ms => ms == null ? null : ms < 3600000 ? duration(Math.round(ms))
    : Math.floor(ms / 3600000) + 'h ' + Math.floor(ms % 3600000 / 60000) + 'm';
  const money = (value, digits = 3) => value == null ? null
    : '≈ ' + value.toLocaleString(undefined, { maximumSignificantDigits:digits });
  const percent = (value, whole) => value == null ? '' : ' · ' + value.toFixed(1) + '% of ' + whole;
  const plural = (count, unit) => count.toLocaleString() + ' ' + unit + (count === 1 ? '' : 's');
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
    'Total run time':measured.duration.total_ms == null ? null : time(measured.duration.total_ms) + ' · ' +
      measured.duration.samples + '/' + result.runs + ' runs measured',
    'Mean run time':time(measured.duration.mean_ms),
    'Failed-run time':time(measured.failed_ms) + percent(measured.failed_pct, 'run time'),
    'Cancelled-run time':time(measured.cancelled_ms),
    'Outside blocks':time(measured.outside_blocks_ms),
    'Extra block attempts':measured.extra_attempts ? 'At least ' + measured.extra_attempts : null,
    'Worker CPU':usage.cpu.total_ms == null ? null : time(usage.cpu.total_ms) + ' · ' + usage.cpu.samples + '/' + result.runs + ' runs',
    'CPU / run time':measured.cpu_pct == null ? null : measured.cpu_pct.toFixed(1) + '% · ' + measured.cpu_pct_runs + ' runs',
    'Peak RSS':usage.peak_rss_bytes == null ? null : (usage.peak_rss_bytes / 1048576).toFixed(1) + ' MiB'
  });

  title('Estimated');
  const projection = estimated?.projection_30d;
  if (estimated) {
    container.append(element('p', 'muted', 'Run time × your rate of ' +
      estimated.hourly_rate.toLocaleString(undefined, { maximumSignificantDigits:15 }) +
      ' per hour, in the same currency. This is not a bill.'));
    fields({
      'All measured runs':money(estimated.total),
      'Mean run, any result':money(estimated.mean_run),
      'Failed runs':money(estimated.failed_runs),
      'Cancelled runs':money(estimated.cancelled_runs),
      'Outside blocks':money(estimated.outside_blocks),
      '30 days at this pace':projection ? money(projection.cost, 2) + ' · about ' +
        plural(Math.round(projection.runs), 'run') + ', projected from ' + projection.sample_runs +
        ' over ' + plural(Number(projection.span_days.toFixed(1)), 'day')
        : 'Needs three measured runs spanning one day'
    });
  } else if (!measured.duration.samples) {
    container.append(element('p', 'muted', 'These runs have no recorded duration, so their cost cannot be estimated.'));
  } else {
    container.append(element('p', 'muted', 'Enter an hourly rate and run the report again to estimate cost.'));
  }

  const key = 'pipelark.costBudget.' + result.pipeline;
  const caption = element('label', '', '30-day budget, in the currency of your hourly rate');
  const budget = element('input');
  const status = element('output');
  budget.type = 'number';
  budget.min = '0';
  budget.step = 'any';
  try { budget.value = localStorage.getItem(key) || ''; } catch {}
  const compare = () => {
    const limit = budget.valueAsNumber;
    const valid = Number.isFinite(limit) && limit >= 0;
    const cost = projection?.cost;
    const over = valid && cost != null && cost > limit;
    // The projection is too rough to call a gap under 5%.
    const near = valid && cost != null && Math.abs(cost - limit) < limit * .05;
    status.className = over || near ? 'notice warn' : 'muted';
    status.textContent = !valid ? ''
      : cost == null ? 'Comparison needs an hourly rate and three measured runs spanning one day.'
        : near ? 'Projected close to budget. The difference is under 5%, too small to call.'
          : over ? 'Projected over budget by ' + money(cost - limit, 2)
            : 'Projected within budget · ' + money(limit - cost, 2) + ' left';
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
  caption.append(budget);
  container.append(caption, status);
  lines('Suggestions', result.suggestions);

  if (result.stages.length) {
    title('Stages by recorded time');
    const list = element('dl');
    for (const [index, stage] of result.stages.entries()) {
      const cost = money(stage.estimated_cost);
      list.append(element('dt', '', (index + 1) + '. ' + stage.block),
        element('dd', '', (time(stage.total_ms) ?? '—') + percent(stage.share_pct, 'stage time') + (cost ? ' · ' + cost : '') +
          ' · ' + plural(stage.samples, 'sample') + (stage.mean_ms == null ? '' : ', mean ' + time(stage.mean_ms)) +
          (stage.cost_per_execution == null ? '' : ' · ' + money(stage.cost_per_execution) + ' per execution') +
          (stage.failed_runs ? ' · last block in ' + plural(stage.failed_runs, 'failed run') : '')));
    }
    container.append(list);
  }

  const runs = result.recent_runs;
  if (runs.length) {
    title(runs.length < measured.duration.samples ? 'Latest ' + runs.length + ' runs' : 'Runs');
    container.append(element('p', 'muted', 'Each run total already includes its blocks, retries and time outside blocks.'));
    for (const run of runs) {
      const priced = (ms, value) => time(ms) + (value == null ? '' : ' · ' + money(value));
      const entry = element('details');
      const list = element('dl');
      for (const stage of run.blocks) {
        list.append(element('dt', '', stage.block), element('dd', '', priced(stage.duration_ms, stage.estimated_cost)));
      }
      if (run.outside_blocks_ms != null) {
        list.append(element('dt', '', 'Outside blocks'), element('dd', '', priced(run.outside_blocks_ms, run.outside_blocks_cost)));
      }
      list.append(element('dt', '', 'Run total'), element('dd', '', priced(run.duration_ms, run.estimated_cost)));
      entry.append(element('summary', '', (run.started_ms == null ? 'Unknown start' : new Date(run.started_ms).toLocaleString()) +
        ' · ' + label(run.state) + ' · ' + priced(run.duration_ms, run.estimated_cost)), list);
      container.append(entry);
    }
  }
  lines('Limitations', result.limitations);
}
