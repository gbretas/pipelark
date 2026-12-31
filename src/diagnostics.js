// Runs inside the Studio module and uses its state and DOM helpers.
// A function, not a const: Studio calls into this file before its top level runs.
function qualityGuidance() {
  return {
    causes:[
      'Schema: a column is missing, repeated or has another type, a required column has nulls, or the output is not a DataFrame or list of objects.',
      'Duplicates: two or more rows share the same unique key.',
      'Volume: the row count is outside the configured range.'
    ],
    steps:[
      'Schema: compare the output with columns and not_null for this block in PIPELARK_QUALITY. Look for a renamed field or a changed type at the source.',
      'Duplicates: look for a join that multiplies rows, a repeated input or overlapping extraction windows.',
      'Volume: compare filters, dates and source size with a recent successful run.',
      'Correct the data or the block. Change a rule only if the new output is expected.'
    ]
  };
}

function diagnosisLists(causes, steps) {
  const nodes = [];
  for (const [title, tag, items] of [['Possible causes', 'ul', causes], ['Next steps', 'ol', steps]]) {
    if (!items.length) continue;
    const list = element(tag);
    list.style.paddingLeft = '20px';
    list.style.overflowWrap = 'anywhere';
    for (const text of items) list.append(element('li', '', text));
    nodes.push(element('strong', '', title), list);
  }
  return nodes;
}

// Takes a live run or a history event. Returns null unless it has a valid block line.
// The kind is optional and must match a label in native.py FAILURE_KINDS.
function pythonFailure({error_line: line, error_kind: kind}) {
  if (!Number.isInteger(line) || line < 1 || line > 4294967295) return null;
  const guidance = {
    exit:['The code ended the process, for example with sys.exit.', 'Return from the block instead of ending the process.'],
    import:['A module, or a name inside it, could not be imported.', 'Install the package in the worker environment, or correct the import.'],
    syntax:['Code loaded at this line has invalid syntax.', 'Correct the file or expression that this line loads.'],
    name:['A variable or function was used before it was defined.', 'Check the spelling and whether every path defines it.'],
    attribute:['An object does not have the attribute or method used here. It may be None or another type.', 'Check what the object is before this line.'],
    key:['A dictionary key or DataFrame column is missing.', 'Compare the names used at this line with the fields in the input.'],
    index:['A position is out of range, often because a list or table is empty.', 'Check the input size and handle empty input.'],
    type:['A value has a type that this operation does not accept, such as None or text instead of a number.', 'Check the types of the values used at this line.'],
    encoding:['Text could not be encoded or decoded.', 'Check the encoding of the source file or response.'],
    value:['A value has an accepted type but invalid content, such as a malformed number, date or JSON text.', 'Check the input for empty or malformed values.'],
    arithmetic:['A calculation failed, for example a division by zero.', 'Check for zero or very large values.'],
    assertion:['An assertion in the code was not met.', 'Compare the asserted condition with the input.'],
    memory:['The worker could not allocate enough memory.', 'Process less data at a time, or give the worker more memory.'],
    file_not_found:['A file or folder does not exist on the worker.', 'Check the path on the machine that runs the worker.'],
    permission:['The worker user is not allowed to do this operation.', 'Check the permissions of the worker user for the file or resource.'],
    timeout:['An operation in the code timed out. This is not the block time limit.', 'Check the service used at this line and the timeout set in the code.'],
    connection:['A connection opened by the code was refused, reset or closed.', 'Check that the worker can reach the service used at this line.'],
    io:['A file, network or other system operation failed.', 'Check the file or service used at this line, and free disk space.'],
    runtime:['The code or a library reported a runtime error.'],
    other:['The code or a library raised an error outside the common categories.']
  };
  const known = typeof kind === 'string' && Object.hasOwn(guidance, kind) ? kind : null;
  const name = known?.replaceAll('_', ' ');
  const [cause, step] = known ? guidance[known] : ['The code at this line raised an exception.'];
  return {
    line, cause, step,
    input:['attribute', 'index', 'key', 'type', 'value'].includes(known),
    fact:(name ? name + ' · ' : '') + 'line ' + line,
    text:'Python error' + (name ? ' (' + name + ')' : '') + ' at line ' + line
  };
}

// Takes one runs.history event. Returns a section, or null unless it failed a quality check
// or recorded a Python error line.
// Uses only the event, so it also works for old runs whose worker log is gone.
function historyQualityFailure(event) {
  if (event?.state !== 'failed') return null;
  const quality = event.quality_failed === true;
  const python = quality ? null : pythonFailure(event);
  if (!quality && !python) return null;
  const {causes, steps} = quality ? qualityGuidance() : {causes:[python.cause], steps:python.step ? [python.step] : []};
  const block = event.block || 'A block';
  const earlier = (event.blocks || []).slice(0, event.completed);
  steps.push((quality ? 'The check runs after the block, so ' : '') + [...earlier, block].join(', ') +
    ' may already have written data. Check their destinations before running again.');
  const section = element('section');
  section.append(element('p', '', (quality ? block + ' returned, but its output failed a quality check.' : python.text + ' of ' + block + '.') +
      ' Later blocks did not start.'),
    ...diagnosisLists(causes, steps),
    element('small', '', quality ? 'History records that a check failed, not which rule.'
      : 'The line refers to ' + (event.revision ? 'revision ' + short(event.revision) : 'the file used by this run, which may have changed since') +
        '. History does not record the error text.'));
  return section;
}

// Known remote check messages, shared by failed runs and scheduled starts.
function remoteFailures(logs) {
  return [
    ['Remote project differs', 'The executor has different files for this pipeline.',
      'Sync the remote project to the same source as the controller.'],
    ['Remote quality settings differ', 'PIPELARK_QUALITY is not identical on the controller and the executor, or only one of them sets it.',
      'Use the same JSON text on both sides. Key order and internal whitespace count.'],
    ['Remote worker unavailable', 'The executor did not return a valid project check. SSH, Pipelark or the project may be unavailable there.',
      'Check SSH access, the Pipelark installation and the project path on the executor. ' + logs]
  ];
}

// Takes the schedule queue. Returns a section, or null when no scheduled start is blocked.
// Matches known messages, but never displays the received text.
function preflightDiagnostic(queue) {
  const message = queue?.preflight_error;
  if (!message) return null;
  const logs = 'Find “Scheduled minute still pending” in the service log of the scheduler.';
  const known = [
    ['Claim storage unavailable', 'The scheduler could not use PIPELARK_SCHEDULE_CLAIM_DIR, which prevents repeated starts. Every schedule that uses this directory is affected.',
      'On the scheduler host, check that the directory is mounted, has free space and inodes, belongs to the service account and has mode 0700. Find “Claim storage unavailable” in the scheduler’s service log for the exact error.',
      'Restore the original directory. Do not replace it with an empty one or unset the variable, because earlier claims would no longer prevent repeated starts.'],
    ...remoteFailures(logs)
  ].find(([text]) => message.includes(text));
  const oldest = queue.pending?.[0];
  const retry = queue.retry_at;
  const next = !Number.isFinite(retry) ? 'The next check runs with the next queued start.'
    : retry * 1000 > Date.now() ? 'Next automatic check: ' + new Date(retry * 1000).toLocaleString() + '.'
    : 'The next automatic check is due.';
  const section = element('section');
  section.append(
    element('p', '', 'The last scheduled start failed its checks before any block ran. ' + next),
    ...diagnosisLists(
      [known?.[1] ?? 'Git sync, the pipeline plan or the executor settings could not be prepared.'],
      [
        ...(known?.slice(2) ?? ['Check Git sync, the pipeline plan and the executor settings. ' + logs]),
        'Keep the schedule active while you fix this. Pausing it or changing its times, recurrence or parameters cancels queued starts.',
        (Number.isFinite(oldest) ? 'The oldest queued start expires at ' + new Date((oldest + 1440) * 60000).toLocaleString() + ', 24 hours after its scheduled time.'
          : 'Queued starts expire 24 hours after their scheduled time.') + ' Review expired minutes with Backfill.'
      ]
    ));
  return section;
}

// Takes the schedule queue. Returns a node, or null when no scheduled start was rejected.
// A rejected start left the queue. Matches known reasons, but never displays the received text.
function rejectionDiagnostic(queue) {
  const minute = queue?.last_rejected;
  if (!Number.isFinite(minute)) return null;
  // UTC, like the queue and the Backfill form.
  const utc = value => new Date(value * 60000).toISOString().slice(0, 16).replace('T', ' ') + ' UTC';
  const accepted = Number.isFinite(queue.last_accepted) ? queue.last_accepted : null;
  const reason = queue.last_rejection_reason;
  const logs = 'Find “Schedule rejected” in the service log of the scheduler.';
  if (!reason) {
    return accepted > minute
      ? element('span', '', 'Last skipped start: ' + utc(minute) + '. A later start was accepted.')
      : element('span', 'warning', 'Last skipped start: ' + utc(minute) + '. No reason is recorded. ' + logs);
  }
  const [, cause, step, recorded] = [
    ['Pipeline missing', 'The pipeline was renamed or removed, or its plan or schedule parameters are invalid in the source used by the scheduler.',
      'Check that the pipeline still exists under this ID, then correct its plan or schedule parameters. With Git sync, confirm that the scheduler accepted the corrected commit.'],
    ['Runs are disabled', 'The scheduler runs with PIPELARK_DISABLE_RUNS=1, so it refuses every start.',
      'If this controller should run pipelines, set PIPELARK_DISABLE_RUNS=0 for the scheduler and restart it.'],
    ['Cannot share live progress', 'The scheduler could not write run progress next to the schedule file.',
      'On the scheduler host, check that the folder of the schedule file is mounted, has free space and is writable by the service account.', true]
  ].find(([text]) => reason.includes(text)) ?? [, 'The scheduler refused the start for another reason.', logs];
  const section = element('section');
  section.append(
    element('p', 'warning', 'The start scheduled for ' + utc(minute) + ' was skipped before any block ran. It will not be retried, and later starts can be skipped too.'),
    ...diagnosisLists([cause], [
      step,
      recorded ? 'Backfill lists this minute as recorded and cannot start it. Check the destination, then recover its data with a manual run.'
        : 'After the fix, preview Backfill ' + (accepted !== null && accepted < minute ? 'from ' + utc(accepted) + ' ' : '') + 'through ' + utc(minute) + ' or later to find skipped starts.'
    ]),
    element('small', '', 'This notice clears after a scheduled start is accepted or the schedule is saved.'));
  return section;
}

// Matches known runtime messages, but never displays them or run variables.
function diagnoseBlock(block) {
  const uuid = block.uuid, language = block.language || 'python';
  const native = inventory?.runtime === 'native';
  const remote = native && !!plan.executor && plan.executor !== 'local';
  const list = names => names.slice(0, 3).join(', ') + (names.length > 3 ? ' and ' + (names.length - 3) + ' more' : '');
  const limits = [['block timeout', block.timeout], ['worker limit', inventory?.block_limit_seconds]]
    .filter(([, seconds]) => seconds > 0).sort((a, b) => a[1] - b[1]);
  const finding = current.findings?.find(item => item.block === uuid)?.reason;
  const result = {
    state:'waiting', summary:'', causes:[], steps:[],
    facts:{
      Upstream:block.upstream.length ? list(block.upstream) : 'None',
      'Time limit':limits.length ? limits[0][1] + ' s · ' + limits[0][0] : 'None',
      ...(remote ? {Executor:plan.executor} : {}),
      ...(finding ? {'Source check':finding} : {})
    }
  };
  const {causes, steps, facts} = result;
  if (finding) steps.push('Resolve the source check finding for this block.');

  if (run?.pipeline !== current.uuid || !run.partition) {
    result.summary = 'No recent run in this controller.';
    return result;
  }
  const index = plan.blocks.indexOf(block);
  if (run.revision !== plan.revision || run.blocks.length !== plan.blocks.length ||
      plan.blocks.some((item, i) => item.uuid !== run.blocks[i])) {
    result.summary = 'The latest run used another revision or block list. It does not describe this block.';
    return result;
  }

  const state = result.state = blockState(index);
  const at = run.completed, last = run.blocks[at], message = run.message || '';
  const attempts = run.attempts[index], elapsed = run.stage_ms?.[index];
  if (attempts) facts.Attempts = attempts;
  if (attempts && !active(run) && Number.isFinite(elapsed)) facts.Duration = duration(elapsed);
  const logs = 'Find “Running ' + run.pipeline + ' in ' + run.partition +
    '” in the terminal or service log of the controller that ran it. Read the error that follows.';
  const confirmStopped = 'Confirm that no worker from this run is still active' + (remote ? ' on ' + plan.executor : '') + '.';
  // The line belongs to the block that was running. Keep it visible even if the run ended another way.
  const python = index === at && language === 'python' ? pythonFailure(run) : null;
  if (python) facts['Python error'] = python.fact;
  const inputCause = 'Input from ' + list(block.upstream) + ' was empty or had an unexpected type or columns.';
  const explainPython = () => {
    result.code = 'Python error';
    causes.push(python.cause);
    if (python.input && block.upstream.length) causes.push(inputCause);
    if (python.step) steps.push(python.step);
    steps.push(logs + ' If line ' + python.line + ' calls other code, the traceback shows where that code failed.');
  };
  const reviewWrites = () => {
    steps.push((block.kind === 'data_exporter' || language === 'sql' ? 'Check' : 'If this block writes to an external system, check') +
      ' the destination for partial or committed writes before running again.');
    const exporters = plan.blocks.slice(0, index).filter(item => item.kind === 'data_exporter').map(item => item.uuid);
    if (exporters.length) {
      steps.push('Without a checkpoint, a new run starts from the first block. Confirm that ' + list(exporters) + ' can write again.');
    }
  };

  if (state === 'completed') {
    result.summary = !attempts ? 'Completed without a new attempt in this run.'
      : attempts > 1 ? 'Completed after ' + attempts + ' attempts.' : 'Completed in the latest run.';
    if (attempts > 1) steps.push('Review earlier attempts for repeated writes. ' + logs);
    if (at === run.blocks.length && run.state === 'failed') {
      result.code = 'Worker shutdown failed';
      result.summary += ' The run failed after its last block, while the worker was closing.';
      steps.push(logs, 'Check external writes before running again.');
    }
    return result;
  }

  if (active(run)) {
    if (index !== at) {
      result.summary = 'Waiting for ' + last + '. Blocks run one at a time.';
    } else if (run.state === 'stopping') {
      result.summary = 'Stop requested. Waiting for the worker to close.';
      reviewWrites();
    } else if (python) {
      result.summary = python.text + '. The worker has not closed yet.';
      explainPython();
      steps.push('Wait for the final result before running again.');
      reviewWrites();
    } else if (!run.stalled) {
      result.summary = attempts ? 'Running now. No problem reported.' : 'Next in order. No attempt reported yet.';
    } else {
      result.code = 'No recent progress';
      result.summary = 'No recent progress from this block.';
      causes.push('The block is still working. Progress is reported only when an attempt starts or finishes.');
      causes.push(language === 'sql' ? 'The query is slow or waiting for a database lock.' : 'The block is waiting for a network service, lock or large input.');
      if (remote) causes.push('The remote executor is overloaded or unreachable.');
      steps.push(language === 'sql' ? 'Check active sessions and locks in the database.'
        : 'Check CPU, memory and open connections of the worker process' + (remote ? ' on ' + plan.executor : '') + '.');
      if (!limits.length) steps.push('No time limit applies. Set timeout in the block metadata if it should stop on its own.');
      steps.push('Check the destination before stopping the run. Stopping does not undo writes.');
    }
    return result;
  }

  if (run.state === 'unknown') {
    result.code = 'Controller disconnected';
    result.summary = attempts ? 'The controller disconnected while this block was running. Its result is unknown.'
      : 'The controller disconnected before this block reported an attempt.';
    causes.push('The controller restarted, stopped or lost its host.');
    steps.push(confirmStopped);
    if (index === at) reviewWrites();
    else if (last) steps.push('Select ' + last + ' to review where progress stopped.');
    return result;
  }

  if (run.state === 'cancelled') {
    result.summary = attempts ? 'The run was stopped while this block was running.' : 'Not started. The run was stopped first.';
    if (index === at) reviewWrites();
    else if (last) steps.push('Select ' + last + ' to review where the run stopped.');
    return result;
  }

  // The controller gave up waiting, so the worker can outlive this failed run.
  if (message.includes('Stop unconfirmed. ')) {
    result.code = 'Stop unconfirmed';
    result.summary = 'Stop was requested, but the executor did not confirm it. The worker may still be running.';
    causes.push('The executor did not finish stopping within 8 seconds, or its connection closed first.');
    steps.push(confirmStopped);
    if (index === at) reviewWrites();
    else steps.push('Select ' + last + ' to review where the run stopped.');
    return result;
  }

  const named = message.includes('lock ' + last + ' ');
  if (at === 0 && !run.attempts[0] && !named) {
    result.summary = 'The run failed before any block started.';
    const known = [
      ['Python worker initialization failed', native ? 'The worker checks every block before the first one starts. At least one check or a worker setting failed.'
        : 'Mage could not load the project, its database or this pipeline.', logs],
      ['Worker startup timed out', 'The worker did not become ready within 60 seconds.', 'Check worker load, project imports and network mounts.'],
      // Combined messages from earlier versions. Keep first: one also contains "Remote project differs".
      ['or worker unavailable', 'The remote project or quality settings differ, or the executor did not answer correctly.',
        'Check SSH access, sync the remote project to the same source and compare PIPELARK_QUALITY on both sides.'],
      ...remoteFailures(logs),
      ['Remote executor lacks heartbeat support', 'The remote Pipelark version is too old for this controller.', 'Upgrade Pipelark on the executor.'],
      ['Could not start the selected worker', 'The worker command could not be started.', 'Check the PIPELARK_PYTHON path' + (remote ? ' and that ssh is installed on the controller' : '') + '.'],
      ['Cannot confirm start in history', 'Run history could not record the start, so no worker was launched.', 'Check history storage and its permissions.']
    ].find(([text]) => message.includes(text));
    result.code = known?.[0] ?? 'Failed before the first block';
    if (known) causes.push(known[1]);
    steps.push(known?.[2] ?? 'Read the run message first. Controller settings errors appear there, not in the log. ' + logs);
    if (native && known?.[0].startsWith('Python worker init')) {
      steps.push('For this block, check ' + ({
        python:'its file, syntax, imports and decorator.',
        sql:'its connection alias in PIPELARK_CONNECTIONS, the environment variable it names and the database driver.'
      }[language] || 'its file and the ' + language + ' toolchain on the worker PATH or in PIPELARK_TOOLCHAINS.'));
    }
    return result;
  }
  if (index !== at) {
    result.summary = 'Not run. The run failed at ' + last + '.';
    steps.push('Select ' + last + ' and resolve its failure first.');
    return result;
  }

  const timedOut = message.includes('Block ' + uuid + ' timed out after ');
  // The error came first. A lost connection or timeout after it is a consequence, not the cause.
  if (python) {
    result.summary = python.text + '. ' + (timedOut ? 'The worker then did not close within the time limit.' : 'Later blocks did not start.');
    explainPython();
    if (remote) steps.push(confirmStopped);
    reviewWrites();
    return result;
  }

  if (timedOut) {
    result.code = 'Block timed out';
    result.summary = 'The block exceeded its time limit and the ' + (remote ? 'controller closed the connection. The worker may still be stopping.' : 'worker was stopped.');
    causes.push(language === 'sql' ? 'The query is slow, reads more data than usual or waits for a lock.'
      : 'The block processes more data than usual or waits for an external service.');
    if (['go', 'rust'].includes(language)) causes.push('Compilation counts toward the block time limit.');
    if (remote) steps.push(confirmStopped);
    steps.push('Use Inspect runs to compare this block with its earlier durations.');
    steps.push(limits[0]?.[0] === 'worker limit'
      ? 'Reduce the work per run, or raise PIPELARK_BLOCK_LIMIT if this duration is expected.'
      : 'Reduce the work per run, or raise timeout in the block metadata if this duration is expected.');
    reviewWrites();
    return result;
  }

  // Drop the block ID first, so a block with the same name as the code cannot match.
  if (/\bQUALITY_FAILED\b/.test(message.replace('Block ' + uuid + ' ', ''))) {
    result.code = 'QUALITY_FAILED';
    result.summary = 'The block returned, but its output failed a quality check. Later blocks did not start.';
    const quality = qualityGuidance();
    causes.push(...quality.causes);
    steps.push(logs + ' It names the failed checks, columns and counts, without cell values.', ...quality.steps);
    reviewWrites();
    return result;
  }

  const lost = message.includes('Remote block ' + uuid + ' ended without confirmation');
  if (!lost && !message.includes('Block ' + uuid + ' failed.')) {
    result.code = 'Block result unconfirmed';
    result.summary = 'The run failed at this block without a confirmed result.';
    causes.push('The worker process ended, or its connection to the controller closed.');
    if (remote) steps.push(confirmStopped);
    steps.push(logs);
    reviewWrites();
    return result;
  }
  result.code = lost ? 'Remote block unconfirmed' : 'Block failed';
  result.summary = lost ? 'The remote block ended without confirming its result.'
    : 'The worker ended before this block completed.';
  if (language === 'sql') {
    causes.push('The database rejected the statement, credentials or connection.');
    causes.push('A query parameter is missing. Only scalar variables and input_N values are bound.');
  } else if (language === 'python') {
    causes.push(native ? 'The block raised an exception, including a missing import or failed quality check.'
      : 'The block or one of its tests raised an exception.');
    if (block.upstream.length) causes.push(inputCause);
    if (block.output?.policy === 'parquet') causes.push('The output is not one flat pandas DataFrame, which the parquet policy requires.');
  } else {
    causes.push(['go', 'rust'].includes(language) ? 'The code did not compile, or the program exited with an error.' : 'The program exited with an error.');
    causes.push('The program did not write exactly one JSON value to stdout.');
    if (block.upstream.length) causes.push('Input from ' + list(block.upstream) + ' cannot be converted to JSON.');
  }
  causes.push(lost ? 'The connection to ' + (plan.executor || 'the executor') + ' closed, or its worker was killed.'
    : 'The operating system killed the worker, for example when memory ran out.');
  if (lost) steps.push(confirmStopped);
  steps.push(logs);
  if (language === 'sql') steps.push('The log shows only the driver and error type. Test the statement on a safe copy with your database client for the full error.');
  else if (!['python', 'sql'].includes(language)) steps.push('Send program logs to stderr and keep stdout for the JSON result.');
  reviewWrites();
  return result;
}

// Fixed labels and numbers only, so the text is safe to paste into a public issue.
// Never add IDs, aliases, the run message or a source check finding.
function supportDetails(block, {code, state, facts}) {
  const local = !plan.executor || plan.executor === 'local';
  const text = Object.entries({
    Pipelark:inventory?.version,
    Runtime:inventory?.runtime === 'native' ? 'native' : 'mage',
    Controller:inventory?.role === 'web' ? 'split' : 'combined',
    Executor:local ? 'local' : 'remote',
    Source:gitMode() ? 'Git' : 'local files',
    Block:block.kind + ' · ' + (block.language || 'python') + ' · ' + (plan.blocks.indexOf(block) + 1) + ' of ' + plan.blocks.length,
    State:state,
    Diagnosis:code,
    'Python error':facts['Python error'],
    Attempts:facts.Attempts,
    Duration:facts.Duration,
    'Time limit':facts['Time limit']
  }).filter(([, value]) => value != null).map(([name, value]) => name + ': ' + value).join('\n');
  const section = element('details'), row = element('div', 'row copy-line');
  const field = element('textarea'), button = element('button', '', 'Copy');
  field.readOnly = true;
  field.value = text;
  field.rows = text.split('\n').length;
  field.setAttribute('aria-label', 'Support details');
  button.type = 'button';
  button.setAttribute('aria-live', 'polite');
  button.onclick = async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = 'Copied';
    } catch {
      field.focus();
      field.select();
      button.textContent = 'Copy manually';
    }
    setTimeout(() => button.textContent = 'Copy', 2200);
  };
  row.append(field, button);
  section.append(element('summary', '', 'Support details'), row,
    element('small', '', 'Leaves out names, hosts, paths, variables and error text. Add the worker’s OS and Python version.'));
  return section;
}

function setupDiagnostics() {
  let panel = $('blockDiagnosis');
  if (!panel) {
    panel = element('details');
    panel.id = 'blockDiagnosis';
    panel.style.marginTop = '12px';
    panel.append(element('summary'), element('div'));
    $('inspectBlock').after(panel);
  }
  const block = file && plan?.blocks.find(item => item.uuid === file.uuid);
  panel.hidden = !block || !current || recovering();
  if (panel.hidden) return;
  const result = diagnoseBlock(block);
  // Status refreshes every second. Keep the DOM and text selection when nothing changed.
  const signature = JSON.stringify([current.uuid, block.uuid, result, run?.revision]);
  if (panel.signature === signature) return;
  panel.signature = signature;

  const [summary, body] = panel.children;
  summary.textContent = 'Diagnose ' + block.uuid + ' · ' + label(result.state);
  const facts = element('dl');
  details(facts, result.facts);
  body.replaceChildren(element('p', '', result.summary), facts, ...diagnosisLists(result.causes, result.steps));
  if (result.code) body.append(supportDetails(block, result));
  body.append(element('small', '', 'Based on run status and block metadata. Studio does not receive tracebacks or block output.' +
    (run?.pipeline === current.uuid && !run.revision ? ' Edits saved after the run started are not reflected.' : '')));
}
