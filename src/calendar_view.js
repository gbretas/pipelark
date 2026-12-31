// Runs inside the Studio module and uses its schedule editor, element, weekdays, wallClock and dayMs.
// Call from previewSchedule(). Builds the guide once, then refreshes the rule summary. Safe to repeat.
function setupCalendarView() {
  if (!$('scheduleRules')) buildScheduleGuide();
  const {times, days, calendar} = scheduleFields();
  const slots = [...new Set(times.filter(Boolean))].sort();
  $('addTime').disabled = times.length >= 24;

  const invalid = ['monthDay','dayInterval','anchorDate'].map(id => $(id))
    .find(input => input.willValidate && !input.validity.valid);
  simulateSchedule();
  const notes = [];
  let rule;
  if (invalid) {
    $('scheduleRule').textContent = invalid.labels[0].firstChild.textContent.trim() + ': ' + invalid.validationMessage;
    return;
  }
  if (calendar?.kind === 'last_day') rule = 'Last day of every month';
  else if (calendar?.kind === 'monthly') {
    rule = 'Day ' + calendar.day + ' of every month';
    const skipped = {29:'Runs in February only in leap years.', 30:'Skips February.',
      31:'Skips months with fewer than 31 days. Choose Month end to run in every month.'}[calendar.day];
    if (skipped) notes.push(skipped);
  } else if (calendar) {
    const start = new Date(calendar.start + 'T00:00:00Z');
    rule = (calendar.every === 1 ? 'Every day' : 'Every ' + calendar.every + ' days') + ' from ' + calendarDate(start);
    if (calendar.every % 7 === 0) notes.push('Always falls on ' + calendarDate(start, {weekday:'long'}) + '.');
  } else {
    rule = {'0,1,2,3,4,5,6':'Every day', '1,2,3,4,5':'Monday to Friday', '0,6':'Saturday and Sunday'}[days] ??
      days.map(day => weekdays[day]).join(', ');
  }
  if (times.filter(Boolean).length > slots.length) notes.push('Repeated times run once.');
  $('scheduleRule').textContent = !rule ? 'Choose at least one day.' : !slots.length ? 'Add a start time.'
    : [rule + ' at ' + slots.join(', ') + ' · ' + zone + '.', ...notes].join(' ');
}

// Client copy of Schedule::due and Calendar::matches. Dates are scheduler wall days at 00:00 UTC.
function scheduleMatches(date, {days, calendar}) {
  if (calendar?.kind === 'interval') {
    const start = Date.parse(calendar.start + 'T00:00:00Z');
    return date >= start && (date - start) % (calendar.every * dayMs) === 0;
  }
  if (calendar?.kind === 'monthly') return date.getUTCDate() === calendar.day;
  if (calendar?.kind === 'last_day') return new Date(+date + dayMs).getUTCDate() === 1;
  return days.includes(date.getUTCDay());
}

// Real minutes for a wall time: none when a clock change skips it, two when it repeats.
function wallInstants(wall, format) {
  const offset = at => {
    const {year, month, day, hour, minute} = Object.fromEntries(format.formatToParts(at).map(p => [p.type, p.value]));
    return Date.UTC(year, month - 1, day, hour, minute) - at;
  };
  return [...new Set([-dayMs, dayMs].map(shift => wall - offset(wall + shift)))].filter(at => at + offset(at) === wall);
}

// Reads the draft and lists its next starts from the reference date. Never sends or stores anything.
function simulateSchedule() {
  const panel = $('scheduleSimulation');
  if (!panel.open) return;
  const reference = $('simulationDate'), result = $('simulationResult'), list = panel.querySelector('ol');
  const {times, days, calendar} = scheduleFields();
  const slots = [...new Set(times.filter(Boolean))].sort();
  const say = text => { result.textContent = text; list.hidden = true; };
  if (!reference.value || !reference.validity.valid) return say('Choose a reference date from 1970 to 9999.');
  if (!slots.length || (!calendar && !days.length) ||
      ['monthDay','dayInterval','anchorDate'].some(id => $(id).willValidate && !$(id).validity.valid)) {
    return say('Choose a date rule and start time.');
  }
  let format;
  try {
    format = new Intl.DateTimeFormat('en', {timeZone:zone, year:'numeric', month:'2-digit', day:'2-digit',
      hour:'2-digit', minute:'2-digit', hourCycle:'h23'});
  } catch {} // The scheduler has no named time zone.

  const from = Date.parse(reference.value + 'T00:00:00Z');
  let first = from, step = dayMs;
  if (calendar?.kind === 'interval') {
    const start = Date.parse(calendar.start + 'T00:00:00Z');
    step *= calendar.every;
    first = start + Math.max(0, Math.ceil((from - start) / step)) * step;
  }
  const starts = [], skipped = [];
  // Ten monthly starts on day 31 span less than two years.
  for (let i = 0; i < 1000 && starts.length < 10; i++) {
    const date = new Date(first + i * step);
    if (!scheduleMatches(date, {days, calendar})) continue;
    for (const slot of slots) {
      const wall = Date.parse('1970-01-01T' + slot + 'Z') + +date;
      const instants = format ? wallInstants(wall, format) : [wall];
      if (!instants.length) skipped.push(calendarDate(date) + ' ' + slot);
      starts.push(...instants.map(at => ({at, date, slot})));
    }
  }
  starts.sort((a, b) => a.at - b.at);
  list.replaceChildren(...starts.slice(0, 10).map(({at, date, slot}) => {
    const row = element('li', 'row spread');
    row.append(calendarDate(date, {weekday:'short', month:'short', day:'numeric', year:'numeric'}),
      element('span', 'mono', slot + (format ? ' · ' + new Date(at).toISOString().slice(0, -8).replace('T', ' ') + ' UTC' : '')));
    return row;
  }));
  list.hidden = false;
  result.textContent = ['Next ' + list.children.length + ' starts from ' + calendarDate(new Date(from)) + ' at 00:00 · ' + zone + '.',
    skipped.length && 'Skipped by a clock change: ' + skipped.join(', ') + '.',
    !format && 'Clock changes are not checked without a named time zone.'].filter(Boolean).join(' ');
}

function calendarDate(date, format = {month:'short', day:'numeric', year:'numeric'}) {
  return date.toLocaleDateString('en', {timeZone:'UTC', ...format});
}

// Writes to the existing fields, so preview, form validation and saving stay unchanged.
function applyScheduleRule({kind, days, day, every, start}) {
  $('repeatKind').value = kind;
  if (days) weekdays.forEach((_, i) => $('weekdays').children[i].setAttribute('aria-pressed', days.includes(i)));
  if (day) $('monthDay').value = day;
  if (every) $('dayInterval').value = every;
  if (start) $('anchorDate').value = start;
  $('repeatKind').onchange();
}

function calendarStyle() {
  if ($('calendarViewStyle')) return;
  const style = element('style', '', `
    #scheduleRules { display:flex; flex-wrap:wrap; gap:6px; margin:6px 0 14px }
    #scheduleRules button { min-height:30px; padding:0 10px; font-size:12px }
    #fillTimes { margin:0 0 14px; font-size:13px }
    #fillTimes .row { flex-wrap:wrap; margin:8px 0 }
    #scheduleRule { display:block; margin:0 0 10px; color:var(--soft); font-size:13px; overflow-wrap:anywhere }
    #scheduleSimulation li { flex-wrap:wrap }
    .calendar caption { caption-side:bottom; padding:6px 0; text-align:left; color:var(--soft) }
    .calendar caption .row { flex-wrap:wrap; margin-top:6px }
    :is(#forecast, #previewDates) td button { width:100%; min-height:30px; padding:0; gap:3px; font-size:12px; font-weight:inherit; color:inherit; background:none; border-color:transparent }
    :is(#forecast, #previewDates) td button:hover { border-color:var(--line) }
    :is(#forecast, #previewDates) td button[aria-pressed=true] { border-color:var(--teal) }
    :is(#forecast, #previewDates) td small { display:inline; margin:0; font-size:10px; color:inherit }
  `);
  style.id = 'calendarViewStyle';
  document.head.append(style);
}

function buildScheduleGuide() {
  calendarStyle();
  const button = (text, action) => {
    const item = element('button', '', text);
    item.type = 'button';
    item.onclick = action;
    return item;
  };

  const rules = element('div');
  rules.id = 'scheduleRules';
  rules.setAttribute('role', 'group');
  rules.setAttribute('aria-label', 'Common rules');
  const fortnight = () => {
    let start = $('anchorDate').value;
    // Without a named time zone, the required date field asks for a start.
    if (!start) try { start = wallClock().toISOString().slice(0, 10); } catch {}
    applyScheduleRule({kind:'interval', every:14, start});
  };
  rules.append(
    button('Every day', () => applyScheduleRule({kind:'weekly', days:[0,1,2,3,4,5,6]})),
    button('Mon–Fri', () => applyScheduleRule({kind:'weekly', days:[1,2,3,4,5]})),
    button('Weekends', () => applyScheduleRule({kind:'weekly', days:[0,6]})),
    button('First of month', () => applyScheduleRule({kind:'monthly', day:1})),
    button('Month end', () => applyScheduleRule({kind:'last_day'})),
    button('Every 2 weeks', fortnight));
  $('scheduleForm').querySelector('label[for=repeatKind]').before(rules);

  const fill = element('details');
  fill.id = 'fillTimes';
  const field = (text, control) => {
    const label = element('label', '', text + ' ');
    label.append(control);
    return label;
  };
  const from = element('input'), to = element('input'), every = element('select');
  from.type = to.type = 'time';
  from.value = '09:00';
  to.value = '17:00';
  for (const minutes of [15, 30, 60, 120, 180, 240, 360, 480, 720]) {
    every.add(new Option(minutes < 60 ? minutes + ' minutes' : minutes === 60 ? 'hour' : minutes / 60 + ' hours', minutes));
  }
  every.value = '60';
  const result = element('output', 'muted');
  let filled = [];
  const replace = button('Replace start times', () => {
    $('times').replaceChildren();
    filled.forEach(addTime);
    previewSchedule();
  });
  const update = () => {
    const [first, last] = [from, to].map(input => {
      const [hour, minute] = input.value.split(':').map(Number);
      return hour * 60 + minute;
    });
    const step = Number(every.value), count = Math.floor((last - first) / step) + 1;
    const valid = count >= 1 && count <= 24;
    filled = valid ? Array.from({length:count}, (_, i) => {
      const minute = first + i * step;
      return String(Math.floor(minute / 60)).padStart(2, '0') + ':' + String(minute % 60).padStart(2, '0');
    }) : [];
    replace.disabled = !valid;
    result.textContent = Number.isNaN(count) ? 'Enter both times.'
      : count < 1 ? 'Choose an end at or after the start.'
      : count > 24 ? count + ' start times. The limit is 24, so use a wider interval.'
      : count + (count === 1 ? ' start time · ' : ' start times · ') + filled[0] + (count > 1 ? ' to ' + filled.at(-1) : '');
  };
  fill.oninput = update;
  // These fields are inside the schedule form. Enter must not save it.
  fill.onkeydown = event => {
    if (event.key !== 'Enter' || !event.target.matches('input')) return;
    event.preventDefault();
    replace.click();
  };
  const range = element('div', 'row'), action = element('div', 'row');
  range.append(field('From', from), field('to', to), field('every', every));
  action.append(replace, result);
  fill.append(element('summary', '', 'Fill times at an interval'), range, action);
  $('times').after(fill);
  update();

  const summary = element('output');
  summary.id = 'scheduleRule';
  $('previewDates').before(summary);

  const simulation = element('details', 'calendar'), reference = element('input');
  simulation.id = 'scheduleSimulation';
  reference.id = 'simulationDate';
  reference.type = 'date';
  reference.min = '1970-01-01';
  reference.max = '9999-12-31';
  // Detached from the form, so this date never blocks or triggers a save.
  reference.setAttribute('form', '');
  try { reference.value = wallClock().toISOString().slice(0, 10); } catch {}
  reference.oninput = simulateSchedule;
  const outcome = element('output'), starts = element('ol');
  outcome.id = 'simulationResult';
  starts.setAttribute('aria-label', 'Simulated starts');
  simulation.append(element('summary', '', 'Simulate from a date'), field('Reference date', reference), outcome, starts,
    element('small', '', 'Uses the rule in this form, even if paused. Nothing is saved or started. Queued work and holds are ignored.'));
  simulation.ontoggle = simulateSchedule;
  $('previewDates').after(simulation);
  $('addTime').addEventListener('click', setupCalendarView);
}

// Call at the end of drawMonth(). Reads the start times that renderCalendar() already placed in each cell.
function showCalendarDays(panel, grid, month, today) {
  calendarStyle();
  const draft = panel.id === 'previewDates';
  const caption = grid.createCaption(), detail = element('div'), actions = element('div', 'row');
  detail.setAttribute('role', 'status');
  caption.append(detail, actions);
  const cells = [...grid.querySelectorAll('td')].slice(month.getUTCDay());
  let total = 0, scheduled = 0;
  cells.forEach((cell, index) => {
    const date = new Date(+month + index * dayMs);
    const starts = cell.title ? cell.title.split(', ') : [];
    total += starts.length;
    scheduled += starts.length > 0;
    if (+date < today || (!draft && !starts.length)) return;
    const pick = element('button');
    pick.type = 'button';
    pick.setAttribute('aria-pressed', 'false');
    pick.append(...cell.childNodes);
    if (starts.length > 1) {
      const count = element('small', '', '×' + starts.length);
      count.setAttribute('aria-hidden', 'true');
      pick.append(count);
    }
    pick.onclick = () => {
      grid.querySelector('td [aria-pressed=true]')?.setAttribute('aria-pressed', 'false');
      pick.setAttribute('aria-pressed', 'true');
      detail.textContent = calendarDate(date, {weekday:'long', month:'short', day:'numeric', year:'numeric'}) + ' · ' +
        (starts.join(', ') || 'No starts');
      if (draft) actions.replaceChildren(...calendarActions(date));
    };
    cell.append(pick);
  });
  detail.textContent = total ? total + (total === 1 ? ' start time on ' : ' start times on ') +
    scheduled + (scheduled === 1 ? ' day' : ' days') + ' this month. Select a day for details.'
    : 'No upcoming start times this month.';
}

function calendarActions(date) {
  const {days, calendar} = scheduleFields();
  const weekday = date.getUTCDay(), day = date.getUTCDate(), start = date.toISOString().slice(0, 10);
  const name = calendarDate(date, {weekday:'long'}) + 's';
  const items = [];
  const add = (text, action) => {
    const item = element('button', '', text);
    item.type = 'button';
    item.onclick = () => {
      action();
      // The preview was drawn again, so this button is gone.
      $('previewDates').querySelector('summary').focus();
    };
    items.push(item);
  };
  if (calendar) add('Only ' + name, () => applyScheduleRule({kind:'weekly', days:[weekday]}));
  else if (!days.includes(weekday)) add('Add ' + name, () => $('weekdays').children[weekday].click());
  else if (days.length > 1) add('Skip ' + name, () => $('weekdays').children[weekday].click());
  if (calendar?.kind !== 'monthly' || calendar.day !== day) {
    add('Monthly on day ' + day, () => applyScheduleRule({kind:'monthly', day}));
  }
  if (calendar?.kind !== 'last_day' && new Date(+date + dayMs).getUTCDate() === 1) {
    add('Last day of every month', () => applyScheduleRule({kind:'last_day'}));
  }
  // A disabled field counts as valid, even when it is empty.
  const typed = $('dayInterval').valueAsNumber;
  const every = Number.isInteger(typed) && typed >= 1 && typed <= 65535 ? typed : 2;
  if (calendar?.kind !== 'interval' || calendar.start !== start) {
    add(every === 1 ? 'Every day from here' : 'Every ' + every + ' days from here',
      () => applyScheduleRule({kind:'interval', every, start}));
  }
  return items;
}
