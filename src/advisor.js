// Runs inside the Studio module. Call after setupReports() each time a plan loads.
function setupTransferAdvisor() {
  const source = plan, pipeline = current.uuid;
  const fanouts = source.blocks.filter(block => block.output?.suggestion && block.output.consumers > 1);
  if (!fanouts.length) return;
  const opener = element('button', 'ghost', 'Transfers');
  opener.setAttribute('aria-haspopup', 'dialog');
  opener.onclick = open;
  $('inspectorPanel').firstElementChild.append(opener);

  // The worker runs blocks in plan order and keeps each output until its last direct reader finishes.
  const spans = new Map();
  source.blocks.forEach((block, step) => {
    for (const parent of block.upstream) {
      const span = spans.get(parent) ?? {from:source.blocks.findIndex(b => b.uuid === parent), readers:[]};
      span.readers.push(block);
      span.to = step;
      spans.set(parent, span);
    }
  });
  const heldAt = step => [...spans.values()].filter(span => span.from < step && step <= span.to).length;

  function recommend({output, python, idle}, use, flat, pressure) {
    if (!python) return ['shared', 'No Python block receives this object directly, so copies add work without protecting a reader.'];
    if (use === 'unknown') {
      return output.policy === 'parquet'
        ? ['parquet', 'Each reader already gets a fresh frame. Confirm how the readers use it before changing the policy.']
        : [output.suggestion.policy, output.suggestion.reason];
    }
    if (use === 'read') {
      if (!pressure) return ['shared', 'Readers leave the object unchanged, so one object can serve all of them.'];
      if (!idle) return ['shared', 'Every step up to the last reader uses this output. Parquet would load it in each of those steps, so it is unlikely to lower the peak.'];
      if (!flat) return ['shared', 'Copies would add memory. Drop unused columns upstream, or return one flat DataFrame so that Parquet becomes an option.'];
      return ['parquet', 'Memory is tight and some steps hold this frame without reading it. Parquet can release it during those steps. Encoding also uses memory, so measure the peak.'];
    }
    if (pressure && flat) return ['parquet', 'Each reader can change its own frame without the original staying in memory beside it. Encoding also uses memory, so measure the peak against copy.'];
    return ['copy', 'Each reader gets its own object. The original and one copy are in memory during each read.' +
      (pressure ? ' Memory is tight, so drop unused columns upstream or return one flat DataFrame to consider Parquet.' : '')];
  }

  async function open() {
    const dialog = element('dialog', 'revision-review');
    dialog.setAttribute('aria-labelledby', 'transfersTitle');
    const heading = element('h2', '', 'Transfers · ' + pipeline);
    heading.id = 'transfersTitle';
    const close = element('button', 'ghost', 'Close');
    close.onclick = () => dialog.close();
    dialog.onclose = () => dialog.remove();
    const header = element('div', 'row spread');
    header.append(heading, close);

    const limit = element('input');
    limit.type = 'number';
    limit.min = '1';
    limit.step = 'any';
    const limitLabel = element('label', '', 'Worker memory limit in MiB, optional ');
    limitLabel.append(limit);
    const memory = element('p');
    memory.setAttribute('role', 'status');
    dialog.append(header, element('p', '', 'Outputs with more than one reader. Answers stay in this dialog and nothing is saved to the pipeline.'),
      limitLabel, memory);

    let peak = null, measured = 'Loading run history…', memoryFailures = 0;
    const cards = fanouts.map(block => {
      const {uuid, output} = block, {from, to, readers} = spans.get(uuid);
      const python = readers.filter(reader => reader.language === 'python').length;
      const item = {output, python, idle:to - from - readers.length};
      const facts = element('dl');
      const show = times => details(facts, {
        Readers:readers.map(reader => reader.uuid).join(', '),
        'Current policy':output.policy,
        'Work per run':output.policy === 'copy' ? readers.length + ' deep copies'
          : output.policy === 'parquet' ? '1 Parquet write · ' + readers.length + ' reads' : 'No copies',
        'Steps until released':to - from + (item.idle ? ' · ' + item.idle + ' without reading it' : ''),
        'Most outputs live at once':Math.max(...Array.from({length:to - from}, (_, i) => heldAt(from + 1 + i))),
        ...times
      });
      show();

      const use = element('select');
      use.append(new Option('Not checked yet', 'unknown'), new Option('Every reader leaves it unchanged', 'read'),
        new Option('A reader changes it', 'write'));
      const useLabel = element('label', '', 'How do the readers use it? ');
      useLabel.append(use);
      const flat = element('input');
      flat.type = 'checkbox';
      const flatLabel = element('label');
      flatLabel.append(flat, ' It is one pandas DataFrame without nested values');
      // SQL and external programs cannot take a DataFrame as input.
      flatLabel.hidden = python < readers.length;

      const pick = element('strong');
      pick.setAttribute('aria-live', 'polite');
      const reason = element('p'), caution = element('p', 'notice warn');
      const line = element('div', 'row copy-line'), yaml = element('input'), copy = element('button', '', 'Copy YAML');
      yaml.readOnly = true;
      yaml.setAttribute('aria-label', 'Output policy YAML for ' + uuid);
      copy.onclick = async () => {
        try {
          await navigator.clipboard.writeText(yaml.value);
          copy.textContent = 'Copied';
        } catch {
          yaml.focus();
          yaml.select();
          copy.textContent = 'Copy manually';
        }
        setTimeout(() => { copy.textContent = 'Copy YAML'; }, 2200);
      };
      line.append(yaml, copy);

      const inspect = element('button', 'ghost', 'Open block');
      inspect.setAttribute('aria-label', 'Open ' + uuid);
      inspect.onclick = () => {
        if (plan !== source || !canLeave()) return;
        dialog.close();
        openBlock(uuid);
      };
      const title = element('div', 'row spread');
      title.append(element('h3', '', uuid), inspect);
      const card = element('section');
      card.style.marginTop = '24px';
      card.append(title, facts, useLabel, flatLabel, pick, reason, caution, line);
      dialog.append(card);

      const draw = pressure => {
        const [policy, why] = recommend(item, use.value, flat.checked, pressure);
        const keep = policy === output.policy;
        pick.textContent = (keep ? 'Keep ' : 'Consider ') + policy;
        reason.textContent = why;
        caution.textContent = !keep && output.policy === 'parquet'
          ? 'Keep parquet if this output is archived to S3 or R2, or if checkpoints save it as a DataFrame.' : '';
        yaml.value = 'pipelark_output: ' + policy;
        line.hidden = keep;
      };
      use.onchange = flat.onchange = update;
      return {block, readers, show, draw};
    });

    function update() {
      const size = limit.valueAsNumber;
      const share = peak != null && size > 0 ? peak / 1048576 / size : null;
      const pressure = memoryFailures > 0 || share >= .8;
      memory.textContent = measured + (share != null ? ' That is ' + Math.round(share * 100) + '% of the limit.'
        : peak != null ? ' Enter the memory limit to compare.' : '');
      for (const card of cards) card.draw(pressure);
    }
    limit.oninput = update;
    dialog.append(element('p', 'muted', 'Peak memory covers the whole Python worker and cannot be assigned to one output. ' +
      'The plan does not show automatic transfer budgets, checkpoints or archives set on the worker. ' +
      'To apply a policy, edit the producer in the pipeline metadata, then compare time and peak memory on the same input.'));
    update();
    document.body.append(dialog);
    dialog.showModal();

    try {
      const {events} = await api('/api/history?pipeline=' + segment(pipeline));
      if (!dialog.isConnected) return;
      const seen = new Set();
      const runs = events.filter(event => {
        if (event.pipeline !== pipeline || !['completed', 'failed', 'cancelled'].includes(event.state) || seen.has(event.partition)) return false;
        seen.add(event.partition);
        return event.blocks?.length === source.blocks.length && event.blocks.every((id, i) => id === source.blocks[i].uuid);
      });
      const peaks = runs.map(event => event.worker_usage?.peak_rss_bytes).filter(Number.isFinite);
      memoryFailures = runs.filter(event => event.state === 'failed' && event.error_kind === 'memory').length;
      if (peaks.length) peak = Math.max(...peaks);
      measured = (peak == null ? 'No finished run with these blocks has a worker memory sample.'
        : 'Highest worker peak: ' + (peak / 1048576).toFixed(1) + ' MiB · ' + peaks.length + '/' + runs.length + ' runs with these blocks measured.') +
        (memoryFailures ? ' Python memory errors: ' + memoryFailures + '.' : '');

      const completed = runs.filter(event => event.state === 'completed');
      const median = uuid => {
        const step = source.blocks.findIndex(block => block.uuid === uuid);
        const times = completed.map(event => event.stage_ms?.[step]).filter(Number.isFinite).sort((a, b) => a - b);
        return times.length ? times[Math.ceil(times.length / 2) - 1] : null;
      };
      for (const {block, readers, show} of cards) {
        const producer = median(block.uuid), times = readers.map(reader => median(reader.uuid));
        show({
          'Producer median':producer == null ? null : duration(producer),
          'Sum of reader medians':times.includes(null) ? null : duration(times.reduce((sum, ms) => sum + ms, 0))
        });
      }
    } catch {
      measured = 'Run history is unavailable. Recommendations use the plan and your answers.';
    }
    update();
  }
}
