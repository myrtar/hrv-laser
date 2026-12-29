'use strict';

// ---------- helpers ----------

const $ = (sel, root) => (root || document).querySelector(sel);
const $$ = (sel, root) => Array.from((root || document).querySelectorAll(sel));

/** Element builder: h('button', {class: 'x', onclick: f}, 'text', child). Text is never parsed as HTML. */
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'class') el.className = v;
    else if (k in el && typeof v !== 'string') el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids.flat()) {
    if (kid === null || kid === undefined || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}

async function api(method, path, body) {
  const opts = { method, headers: {} };
  if (body instanceof FormData) {
    opts.body = body;
  } else if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  if (!res.ok) throw new Error((await res.text()) || res.statusText);
  const type = res.headers.get('content-type') || '';
  return type.includes('application/json') ? res.json() : res;
}

let toastTimer = null;
function toast(msg, ok) {
  const t = $('#toast');
  t.textContent = msg;
  t.className = ok ? 'toast ok' : 'toast';
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, ok ? 1500 : 5000);
}

/** Runs an action, reports failures, refreshes the show afterwards. */
async function act(fn, okMsg) {
  try {
    await fn();
    if (okMsg) toast(okMsg, true);
    await refresh();
  } catch (e) {
    toast(e.message);
  }
}

const control = (action, extra) => act(() => api('POST', '/api/control', Object.assign({ action }, extra || {})));
const takeContent = (content) => act(() => api('POST', '/api/take', content), 'On air');

function debounce(fn, ms) {
  let t = null;
  return (...args) => { clearTimeout(t); t = setTimeout(() => fn(...args), ms); };
}

// ---- event times: UTC, 24-hour ----

/** "1400", "14:00", "1400Z" (any case) -> "14:00"; anything else -> null. */
function parseUtcTime(v) {
  const m = (v || '').trim().toUpperCase().replace(/Z$/, '').match(/^([01]?\d|2[0-3]):?([0-5]\d)$/);
  return m ? `${m[1].padStart(2, '0')}:${m[2]}` : null;
}

/** Date + time inputs for one end of an event; server times are UTC "YYYY-MM-DDTHH:MM:SS". */
function utcFields(which, label, value) {
  const time = h('input', {
    name: which + '_time', required: true, placeholder: '1400', inputmode: 'numeric', autocomplete: 'off',
    title: '24-hour UTC: 1400, 14:00 or 1400Z', value: (value || '').slice(11, 16),
  });
  time.addEventListener('blur', () => { const t = parseUtcTime(time.value); if (t) time.value = t; });
  return [
    h('label', {}, `${label} date (UTC)`, h('input', { name: which + '_date', type: 'date', required: true, value: (value || '').slice(0, 10) })),
    h('label', {}, `${label} time (UTC, 24 h)`, time),
  ];
}

/** The form's UTC time for `which` ("start" / "end"), as the server wants it. */
function utcValue(form, which) {
  const date = form.elements[which + '_date'].value;
  const time = parseUtcTime(form.elements[which + '_time'].value);
  if (!date || !time) throw new Error('Event times are UTC, 24-hour: e.g. 1400, 14:00 or 1400Z');
  return `${date}T${time}:00`;
}

function showUtcNow() {
  const el = $('#utc-now');
  if (el) el.textContent = new Date().toISOString().slice(0, 16).replace('T', ' ') + ' UTC';
}

function fmtSecs(s) {
  s = Math.max(0, Math.round(s));
  const m = Math.floor(s / 60);
  return m ? `${m}:${String(s % 60).padStart(2, '0')}` : `${s}s`;
}

// ---------- state ----------

let state = { show: { items: [], events: [], boards: [], groups: [] }, now: null, patterns: [], animations: [], media: [], text: { height: 0.4, speed: 1, ticker_speed: 1 } };
let showJson = '';
let thumbVersion = 0;
/** True while a row is being dragged: re-rendering the lists then would drop it. */
let dragging = false;
/** Row whose grip gets the focus back after the lists re-render (keyboard reordering). */
let regrip = null;
const rowKey = (group, id) => `${group || ''}/${id}`;

function eventName(id) {
  const e = state.show.events.find((x) => x.id === id);
  return e ? e.name : id;
}

function boardTitle(id) {
  const b = state.show.boards.find((x) => x.id === id);
  return b ? b.title : id;
}

/** The show's media by type: SVG drawings, and ILDA (.ild) animations. */
const svgs = () => state.media.filter((m) => m.toLowerCase().endsWith('.svg'));
const ilds = () => state.media.filter((m) => m.toLowerCase().endsWith('.ild'));
/** What a media file plays as. */
const mediaContent = (name) => (name.toLowerCase().endsWith('.ild') ? { kind: 'ilda', file: name } : { kind: 'svg', file: name });

function contentLabel(c) {
  switch (c.kind) {
    case 'text': case 'marquee': return c.text.replace(/\n/g, ' | ');
    case 'svg': return c.file;
    case 'ilda': return c.file;
    case 'cw': return `CW ${c.wpm || 15} wpm: ${c.text}`;
    case 'pings': {
      const on = pingsMarks(c).filter((m) => m.on !== false);
      const n = (k) => on.filter((m) => m.marker === k).length;
      const parts = [[n('fox'), 'fox', 'foxes'], [n('decoy'), 'decoy', 'decoys']].filter(([k]) => k).map(([k, a, b]) => `${k} ${k === 1 ? a : b}`);
      if (n('shield') + n('dot')) parts.push('booth');
      return parts.length ? `pings on ${c.file}: ${parts.join(', ')}` : `map ${c.file}`;
    }
    case 'trace': return 'trace ' + c.file;
    case 'animation': return 'animation ' + c.name;
    case 'pattern': return 'pattern ' + c.name;
    case 'countdown': return 'countdown: ' + eventName(c.event);
    case 'leaderboard': return `participants (${c.order === 'alpha' ? 'A-Z' : 'by rank'}): ` + boardTitle(c.board);
    case 'leaders': return `top ${c.top || 3}: ` + boardTitle(c.board);
    case 'group': {
      const g = state.show.groups.find((x) => x.id === c.group);
      return 'group: ' + (g ? g.name : c.group) + (c.count > 1 ? ` ×${c.count}` : '');
    }
    case 'radio': return c.scan ? `radio: strongest of ${groupName(c.scan)}` : `radio ${c.name} ${Number(c.freq_mhz).toFixed(3)}`;
    default: return c.kind;
  }
}

const groupName = (id) => (state.show.groups.find((x) => x.id === id) || { name: id }).name;

/** Re-fetches the show. From the timer it leaves the page alone while someone is typing. */
async function refresh(fromTimer) {
  const next = await api('GET', '/api/state');
  if (next.build && next.build !== document.body.dataset.build && !refresh.warned) {
    refresh.warned = true;
    toast(`The laser is running build ${next.build}; this page is from ${document.body.dataset.build}. Reload the page.`);
  }
  const json = JSON.stringify([next.show, next.media]);
  state = next;
  renderNow(next.now);
  renderPassword(next.password);
  renderSignals();
  if (json === showJson || dragging) return;
  const typing = document.activeElement && document.activeElement.closest('.panel') &&
    /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName);
  if (fromTimer && typing) return;
  showJson = json;
  thumbVersion++;
  renderItems();
  renderGroups();
  renderTake();
  renderEvents();
  renderBoards();
  renderMedia();
}

// ---------- now playing ----------

function renderNow(np) {
  if (!np) return;
  state.now = np;
  radioLive(np.radio);
  apiLive(np.fetch);
  feedLive(np.feeds);
  const resting = np.resting !== null && np.resting !== undefined && !np.take && !np.blackout;
  const mode = np.blackout ? 'blackout' : np.setup ? 'setup' : np.take ? 'take' : resting ? 'rest' : np.hold ? 'hold' : np.locked ? 'group' : 'auto';
  const badge = $('#mode');
  badge.textContent = mode.toUpperCase();
  badge.className = 'mode ' + mode;
  $('#now-label').textContent = np.label;
  $('#now-time').textContent = np.remaining !== null && np.remaining !== undefined
    ? fmtSecs(np.remaining) + ' left'
    : fmtSecs(np.elapsed);
  renderProgress(np);
  $('#next').textContent = np.next ? 'next: ' + np.next : '';
  renderTransport(np);

  renderBeacons(np.beacons || []);

  renderOutputHealth(np);
  const hz = np.frame_points ? np.pps / np.frame_points : 0;
  stat('#st-points', np.frame_points ? `${np.frame_points} per frame` : '–');
  stat('#st-freq', hz ? `${hz.toFixed(0)} Hz${hz < 30 ? ', flickers' : ''}` : '–', hz && hz < 30 ? 'warn' : '');
  $('#st-freq').title = hz && hz < 30 ? 'Below ~30 Hz the image flickers: shorten the text or simplify the drawing' : '';

  $$('#items .item').forEach((li) => li.classList.toggle('playing', li.dataset.id === np.item && !np.take));
  $$('#groups .item').forEach((li) => li.classList.toggle('playing', li.dataset.id === np.member && !np.take));
  renderCal(np.calibration);
  renderSize(np.calibration);
  renderShift(np.laser_shift_us, np.laser_shift_step_us);
  renderCorner(np);
  const slider = $('#rest');
  if (document.activeElement !== slider) {
    slider.value = np.rest_percent || 0;
    showRest(np.rest_percent || 0);
  }
}

/** The bar behind "12 s left": how far along the way to the next slide (or the end of a rest)
 *  this one is. A segment's length is taken when it starts: when the time left jumps up. */
const progress = { key: null, total: 0, left: 0 };
function renderProgress(np) {
  const bar = $('#now-progress');
  const left = np.remaining;
  if (left === null || left === undefined || np.blackout || np.take) { bar.hidden = true; progress.key = null; return; }
  const key = `${np.item}|${np.member}|${np.resting !== null && np.resting !== undefined}`;
  if (key !== progress.key || left > progress.left + 0.5) {
    progress.key = key;
    progress.total = (np.resting !== null && np.resting !== undefined ? 0 : np.elapsed || 0) + left;
  }
  progress.left = left;
  progress.total = Math.max(progress.total, left);
  bar.hidden = !(progress.total > 0);
  bar.style.width = `${(100 * (1 - left / progress.total)).toFixed(1)}%`;
}

// ---------- beacons ----------

/** What each beacon being sent looks like in the top bar, by event and channel: its element,
 *  and `began`, the time (performance.now) its current repeat started. */
const beaconDots = new Map();

function channelLabel(channel) {
  const names = (state.show.settings && state.show.settings.signal_names) || {};
  return names[channel] ? `${names[channel]} (${channel})` : channel;
}

function renderBeacons(list) {
  const now = performance.now();
  const keys = new Set();
  list.forEach((b) => {
    const key = JSON.stringify([b.event, b.channel, b.text, b.unit, b.length]);
    keys.add(key);
    let d = beaconDots.get(key);
    const cycle = b.length * 1000;
    const began = now - b.at * 1000;
    if (!d) {
      d = { began, dot: h('i', { 'aria-hidden': 'true' }), label: h('span', {}) };
      d.el = h('span', { class: 'beacon' }, d.dot, d.label);
      beaconDots.set(key, d);
    } else {
      // How much later this puts the start than thought. Earlier means this one came with
      // less delay, so it's nearer the truth; a little later is only the network.
      const late = ((began - d.began + cycle / 2) % cycle + cycle) % cycle - cycle / 2;
      d.began += late < 0 || late > 300 ? late : late * 0.05;
    }
    d.b = b;
    d.el.classList.toggle('stuck', !b.out && !b.blackout);
    d.label.textContent = b.out ? `Sending code: ${b.name || b.channel}` : `Not sending${b.blackout ? ' (blackout)' : ''}: ${b.name || b.channel}`;
    d.el.title = b.out
      ? `${b.event_name}: "${b.text}" on ${b.channel}. The dot blinks with the code being sent to the DAC; it can't tell whether the emitter is lit. Check with a camera.`
      : b.blackout ? `${b.event_name}: the blackout has every color channel off. It starts again from the beginning when the show resumes.`
      : `${b.event_name}: the output isn't responding, so nothing is going out on ${b.channel}.`;
  });
  beaconDots.forEach((d, key) => { if (!keys.has(key)) beaconDots.delete(key); });
  const els = [...beaconDots.values()].map((d) => d.el);
  const box = $('#beacons');
  if (els.length !== box.children.length || els.some((el, i) => el !== box.children[i])) box.replaceChildren(...els);
  box.hidden = !els.length;
}

function blinkBeacons() {
  const now = performance.now();
  beaconDots.forEach(({ b, began, dot }) => {
    const at = (((now - began) / 1000) % b.length + b.length) % b.length / b.unit;
    dot.classList.toggle('lit', b.out && b.marks.some(([from, to]) => at >= from && at < to));
  });
}

// ---------- transport ----------

const ICONS = {
  play: '<path d="M7.5 4.5v15L19.5 12z"/>',
  pause: '<rect x="6" y="4.5" width="4" height="15" rx="1"/><rect x="14" y="4.5" width="4" height="15" rx="1"/>',
  stop: '<rect x="5.5" y="5.5" width="13" height="13" rx="1.5"/>',
  prev: '<rect x="5" y="5" width="2.5" height="14" rx="1"/><path d="M19 5v14L8.5 12z"/>',
  next: '<rect x="16.5" y="5" width="2.5" height="14" rx="1"/><path d="M5 5v14l10.5-7z"/>',
  pencil: '<path d="M15.2 4.3l4.5 4.5L8.9 19.6 3.6 20.4l.8-5.3z"/><path d="M13.6 5.9l4.5 4.5" style="stroke:var(--card);stroke-width:1.4"/>',
};

/** A small button showing just an icon, named for screen readers and on hover. */
function iconButton(name, label, onclick) {
  const b = h('button', { class: 'icon', onclick });
  setIcon(b, name, label);
  return b;
}
/** Puts an icon on a button (drawn, so phones don't swap in a colour emoji). 'playpause'
 *  is the U+23EF character instead, held to its text form. */
function setIcon(btn, name, label) {
  if (btn.dataset.icon !== name) {
    if (name === 'playpause') btn.innerHTML = '<span class="glyph" aria-hidden="true">\u23EF\uFE0E</span>';
    else btn.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true">${ICONS[name]}</svg>`;
    btn.dataset.icon = name;
  }
  if (label) { btn.title = label; btn.setAttribute('aria-label', label); }
}

/** Why the show is paused (what ▶ on the main transport would undo), or null while it runs. */
function pausedBy(np) {
  if (!np) return null;
  return np.blackout ? 'blackout' : np.take ? 'take' : np.hold ? 'hold' : np.locked ? 'group' : null;
}

/** The group member whose button put the take on air, as "group/member"; cleared once it ends. */
let takenFrom = null;

/** Whether a playlist row is the one the show is holding on (a group's: locked to). */
function itemHeld(np, group, id) {
  if (!np) return false;
  return group ? !!np.take && takenFrom === `${group}/${id}` : (!!np.hold || !!np.locked) && !np.take && np.item === id;
}

/** Whether the show is locked to this group, from its card or from a playlist slot. */
const groupLocked = (np, id) => !!np && np.locked === id && !np.take;

function renderItemButton(btn) {
  const d = btn.dataset;
  const held = d.whole ? groupLocked(state.now, d.whole) : itemHeld(state.now, d.group || null, d.item);
  setIcon(btn, held ? 'play' : 'playpause', held ? 'Let the show carry on'
    : d.whole || d.slides ? 'Play only this group, item after item' : 'Show this now and hold on it');
  btn.classList.toggle('on', held);
}

function renderTransport(np) {
  if (!np.take) takenFrom = null;
  const paused = pausedBy(np);
  const pp = $('#hold');
  setIcon(pp, paused ? 'play' : 'pause',
    paused === 'blackout' ? 'Blacked out: end the blackout'
      : paused === 'take' ? 'On a take: release it and carry on'
        : paused === 'hold' ? 'Paused on this item: carry on'
          : paused === 'group' ? 'Playing only this group: carry on with the playlist' : 'Pause on this item');
  pp.classList.toggle('on', !!paused);
  const bo = $('#blackout');
  setIcon(bo, 'stop', np.blackout ? 'Stop: blackout is on. Tap again (or play) to resume' : 'Stop: blackout, every color channel off');
  bo.classList.toggle('on', !!np.blackout);
  $$('button.pp').forEach(renderItemButton);
}

/** Play/pause on the main transport: pause holds on this item; play undoes whatever paused it,
 *  or lets go of a group the show is locked to. */
function playPause() {
  const paused = pausedBy(state.now);
  if (paused === 'blackout') return control('blackout', { on: false });
  if (paused === 'take') return control('release');
  return control('hold', { on: !paused });
}

const OUTPUT_NAMES = { helios: 'Helios DAC', audio: 'Headphone jack', sim: 'Simulator' };

/** Whether the output is reaching the mirrors: in the status card and on the header dot.
 *  (The scope shows what the program sends, so it can't tell.) */
function renderOutputHealth(np) {
  const name = OUTPUT_NAMES[np.output] || np.output || 'Output';
  // Setup mode pauses the show the same way a stall does, so say which it is.
  const down = (!!np.output_down || !!np.frozen) && !np.setup;
  const alert = $('#output-alert');
  const msg = np.setup
    ? (np.blackout ? 'Wi-Fi setup is open, but the blackout keeps the laser off' : `Wi-Fi setup has the laser (${np.setup}); the show is paused`)
    : np.output_down ? 'Nothing is reaching the mirrors: show paused, reconnecting…'
      : np.frozen ? 'Output stalled: show paused until it\'s back' : '';
  if (alert.textContent !== msg) alert.textContent = msg;
  alert.className = down ? 'down' : 'note';
  alert.hidden = !msg;
  const drops = np.output_reconnects > 0 ? ` · ${np.output_reconnects} reconnect${np.output_reconnects > 1 ? 's' : ''}` : '';
  stat('#st-dac', `${name} · ${np.output_down ? 'not responding' : np.frozen ? 'stalled' : 'connected'}${drops}`,
    down ? 'bad' : drops ? 'warn' : '');
  latest = np;
  renderStatus();
}

/** Sets one value in the status card, touching the page only when it changes. */
function stat(sel, text, cls) {
  const el = $(sel);
  if (el.textContent !== text) el.textContent = text;
  el.className = cls || '';
}

/** Whether the page's live connection to the laser is up. */
let linked = false;
/** The latest status from the laser (the live updates don't all go through `state`). */
let latest = {};

/**
 * The status light, worst first: red when the page has lost the laser, pulsing red when the
 * output isn't reaching the mirrors, amber when the Pi's supply or temperature was, is, or
 * looks likely to be a problem, blue otherwise. The power details are in the status card.
 */
function renderStatus() {
  const np = latest || {};
  const outDown = linked && (!!np.output_down || !!np.frozen) && !np.setup;
  const p = np.power || {};
  const powerWarn = linked && p.available && p.warn;
  const dot = $('#conn');
  dot.classList.toggle('ok', linked);
  dot.classList.toggle('down', outDown);
  dot.classList.toggle('warn', powerWarn && !outDown);
  dot.setAttribute('aria-label', !linked ? 'Not connected to the laser' : outDown ? 'Output not responding'
    : powerWarn ? 'Power or temperature warning' : 'All OK');
  renderPower(p);
}

/** Pi power and temperature rows. Off a Pi there's no supply report: the power row hides
 *  and the temperature (if the host has one) is just "CPU temp". */
function renderPower(p) {
  const pi = !!p.available;
  $('#st-power-k').hidden = $('#st-power').hidden = !pi;
  if (pi && p.supply) stat('#st-power', p.supply.text, p.supply.level === 'ok' ? '' : p.supply.level);
  const t = p.thermal;
  $('#st-temp-k').hidden = $('#st-temp').hidden = !t;
  $('#st-temp-k').textContent = pi ? 'Pi temp' : 'CPU temp';
  if (t) stat('#st-temp', t.text, t.level === 'ok' ? '' : t.level);
}

/** Laser timing in effect; `step` is set when it moves in whole points (Helios), not µs. */
function renderShift(us, step) {
  if (us === null || us === undefined) return;
  const slider = $('#shift'), num = $('#shift-num');
  if (step) slider.step = step;
  if (document.activeElement !== slider && !slider.dragging) slider.value = us;
  if (document.activeElement !== num) num.value = us;
  const points = step ? ` (${Math.round(us / step)} points)` : '';
  $('#shift-val').textContent = (us > 0 ? '+' : '') + us + ' µs' + points;
  $('#shift-step').textContent = step
    ? `It moves a point at a time (${Math.round(step)} µs here); typical galvos need +100 to +300 µs.`
    : '';
}

/** The corner dwell in use: measured (a tooth of the corners pattern, or in between), or the config's. */
function renderCorner(np) {
  const teeth = state.corner_teeth || [];
  const box = $('#corner-teeth');
  if (box.children.length !== teeth.length) {
    box.replaceChildren(...teeth.map((n, i) => h('button', { type: 'button', title: `Hold corners ${n} point${n === 1 ? '' : 's'}`, onclick: () => setCorner(n) }, String(i + 1))));
    drawCornerKey(teeth.length);
  }
  const measured = np.calibration && np.calibration.corner_points;
  [...box.children].forEach((b, i) => {
    const on = teeth[i] === measured;
    b.classList.toggle('accent', on);
    b.setAttribute('aria-pressed', on);
  });
  const slider = $('#corner');
  if (document.activeElement !== slider && !slider.dragging) {
    slider.value = np.corner_points;
    showCorner(np.corner_points, !!measured, np.pps);
  }
  $('#corner-clear').hidden = !measured;
}

function showCorner(points, measured, pps) {
  const us = pps ? ` (${Math.round(points / pps * 1e6)} µs)` : '';
  $('#corner-val').textContent = `${points} point${Number(points) === 1 ? '' : 's'}${us}${measured ? '' : ' · not measured'}`;
}

function setCorner(points) {
  return api('POST', '/api/control', { action: 'corner', points }).catch((e) => toast(e.message));
}

/** What to look for: the comb with its first teeth falling short, touching from the fourth on. */
function drawCornerKey(n) {
  const w = 18, x0 = 22, line = 14, foot = 46;
  let d = `M${x0} ${foot}`, labels = '';
  for (let i = 0; i < n; i++) {
    const x = x0 + w * i + w / 2, short = Math.max(0, 3 - i) * 3.5;
    d += short ? `L${x - 2} ${line + short + 2}Q${x} ${line + short - 2} ${x + 2} ${line + short + 2}` : `L${x} ${line}`;
    d += `L${x + w / 2} ${foot}`;
    labels += `<text x="${x}" y="58">${i + 1}</text>`;
  }
  $('#corner-key').innerHTML = `<path d="${d}"/><path d="M${x0 - w / 2} ${line}H${x0 + w * (n - 0.3)}"/>${labels}`;
}

/** Show size, part of the live calibration. */
function renderSize(cal) {
  const slider = $('#size');
  if (!cal || document.activeElement === slider) return;
  const pct = Math.round((cal.size || 1) * 100);
  slider.value = pct;
  $('#size-val').textContent = pct + '%';
}

/** Explains a rest percentage in terms of a typical 9-second slide. */
function showRest(pct) {
  $('#rest-val').textContent = pct + '%';
  const rest = pct > 0 ? 9 * pct / (100 - pct) : 0;
  $('#rest-hint').textContent = pct > 0
    ? `Mirrors parked, laser off for ~${rest.toFixed(1)} s after a 9 s slide; galvos busy ${100 - pct}% of the time.`
    : 'Off: galvos run continuously. Raise it if the galvo board or laser runs hot.';
}

// ---------- playlist ----------

const KIND_NAMES = { text: 'Text', marquee: 'Marquee', cw: 'CW', pings: 'Pings', countdown: 'Countdown', leaders: 'Leaders', leaderboard: 'Participants rank', svg: 'SVG', ilda: 'ILDA', trace: 'Trace', animation: 'Animation', pattern: 'Pattern', group: 'Group', proprioception: 'Self-check', radio: 'Radio', api: 'API' };

/** API base for the main playlist (group null) or a group's members. */
const listPath = (group) => (group ? `/api/groups/${encodeURIComponent(group)}` : '/api');

const rowIds = (list) => [...list.children].map((r) => r.dataset.id).filter(Boolean);

/** Moves a group's item to another group, to come `index`th there. An editor open on it
 *  goes along. */
function moveItem(from, id, to, index) {
  return act(async () => {
    const r = await api('POST', `${listPath(from)}/items/${encodeURIComponent(id)}/move`, { to, index })
      .catch((e) => { showJson = ''; throw e; });
    if (regrip === rowKey(from, id)) {
      regrip = rowKey(to, r.id);
      collapsed.delete(to);
    }
    if (editing && editingGroup === from && editing.id === id) {
      editing = Object.assign({}, editing, { id: r.id });
      editingGroup = to;
    }
  }, `Moved to ${groupName(to)}`);
}

/** Drags a row by its grip to a new place in its list, or in another group's (`move`),
 *  scrolling the page near the top and bottom edges; saves on release. Over a folded group
 *  it stays put, and goes to that group's end if let go there. Pointer events, so touch works too.
 *  Listens on the window, not the grip: moving the row in the page drops any pointer
 *  capture the grip had, and its events would stop after the first slot. */
function dragRow(ev, li, save, move) {
  if (ev.button !== 0) return;
  ev.preventDefault();
  const home = li.parentElement;
  let list = home;
  let folded = null;
  const before = rowIds(list).join();
  const pointer = ev.pointerId;
  dragging = true;
  li.classList.add('dragging');
  let y = ev.clientY;
  const place = () => {
    // (Between two cards, it stays with the one it's in.)
    const card = move && $$('#groups .group-card').find((c) => { const b = c.getBoundingClientRect(); return y >= b.top && y < b.bottom; });
    const fold = card && card.classList.contains('collapsed') && !card.contains(li) ? card : null;
    if (folded !== fold) {
      if (folded) folded.classList.remove('drop');
      if (fold) fold.classList.add('drop');
      folded = fold;
    }
    if (fold) return;
    if (card && !card.classList.contains('collapsed')) list = $('.items', card);
    const rows = [...list.children].filter((r) => r !== li && r.dataset.id);
    const next = rows.find((r) => { const b = r.getBoundingClientRect(); return y < b.top + b.height / 2; });
    if (next) { if (li.nextElementSibling !== next) list.insertBefore(li, next); } else if (list.lastElementChild !== li) list.append(li);
  };
  const top = $('.bar').getBoundingClientRect().bottom;
  const scroller = setInterval(() => {
    const step = y < top + 50 ? -14 : y > window.innerHeight - 50 ? 14 : 0;
    if (step) { window.scrollBy(0, step); place(); }
  }, 16);
  const done = new AbortController();
  window.addEventListener('pointermove', (e) => {
    if (e.pointerId !== pointer) return;
    e.preventDefault();
    y = e.clientY;
    place();
  }, { signal: done.signal, passive: false });
  const end = (e) => {
    if (e.pointerId !== undefined && e.pointerId !== pointer) return;
    done.abort();
    clearInterval(scroller);
    li.classList.remove('dragging');
    dragging = false;
    if (folded) {
      folded.classList.remove('drop');
      move(folded.dataset.group, rowIds($('.items', folded)).length);
    } else if (list !== home) {
      // (By the row itself: the other group may have an item with the same id.)
      move(list.closest('.group-card').dataset.group, [...list.children].filter((r) => r.dataset.id).indexOf(li));
    } else if (rowIds(list).join() !== before) save(rowIds(list));
  };
  window.addEventListener('pointerup', end, { signal: done.signal });
  window.addEventListener('pointercancel', end, { signal: done.signal });
  // Released outside the window (or the tab lost focus): drop it where it is.
  window.addEventListener('blur', end, { signal: done.signal });
}

/** A row's pause button: shows the item now and holds on it (a group member goes on as a
 *  take; a group's slot plays the group's items, each for its own time). Pressed again,
 *  when it shows play, it lets the show carry on. */
function ppButton(item, group) {
  const btn = h('button', { class: 'icon pp', 'data-item': item.id });
  if (group) btn.dataset.group = group;
  const slides = item.content.kind === 'group' ? item.content.group : null;
  if (slides) btn.dataset.slides = slides;
  btn.onclick = () => {
    if (itemHeld(state.now, group, item.id)) return group ? control('release') : control('hold', { on: false });
    if (group) {
      takenFrom = `${group}/${item.id}`;
      return takeContent(Object.assign({}, item.content, item.effects ? { effects: item.effects } : {}, { scale: item.scale === undefined ? 1 : item.scale }, item.smoothing !== undefined && item.smoothing !== null ? { smoothing: item.smoothing } : {}));
    }
    if (slides) return control('group', { id: slides, slot: item.id });
    return act(() => api('POST', '/api/control', { action: 'play', id: item.id })
      .then(() => api('POST', '/api/control', { action: 'hold', on: true })));
  };
  renderItemButton(btn);
  return btn;
}

/** A group card's pause button: plays only that group's items until pressed again. */
function groupButton(id) {
  const btn = h('button', { type: 'button', class: 'icon pp', 'data-whole': id });
  btn.onclick = () => (groupLocked(state.now, id) ? control('hold', { on: false }) : control('group', { id }));
  renderItemButton(btn);
  return btn;
}

/** Item rows with a drag grip, play/take, skip, edit and delete. Used for the playlist and for groups. */
function renderList(list, items, group) {
  list.replaceChildren();
  const base = listPath(group);
  // If saving fails, the next refresh puts the rows back where the server has them.
  const save = (ids) => act(() => api('PUT', `${base}/order`, { ids }).catch((e) => { showJson = ''; throw e; }));
  items.forEach((item, i) => {
    const path = `${base}/items/${encodeURIComponent(item.id)}`;
    const li = h('li', { class: 'item' + (item.enabled ? '' : ' off'), 'data-id': item.id });
    const grip = h('button', {
      class: 'grip',
      title: `Drag to reorder${group ? ', or into another group' : ''} (or focus and use ↑ ↓)`,
      'aria-label': 'Reorder',
      onpointerdown: (ev) => dragRow(ev, li, save, group && ((to, index) => moveItem(group, item.id, to, index))),
      onkeydown: (ev) => {
        const d = ev.key === 'ArrowUp' ? -1 : ev.key === 'ArrowDown' ? 1 : 0;
        if (!d) return;
        if (i + d < 0 || i + d >= items.length) {
          // Past the end of its group: on into the next one.
          const groups = state.show.groups;
          const to = group && groups[groups.findIndex((g) => g.id === group) + d];
          if (!to) return;
          ev.preventDefault();
          regrip = rowKey(group, item.id);
          moveItem(group, item.id, to.id, d > 0 ? 0 : to.items.length);
          return;
        }
        ev.preventDefault();
        const ids = items.map((x) => x.id);
        [ids[i], ids[i + d]] = [ids[i + d], ids[i]];
        regrip = rowKey(group, item.id);
        save(ids);
      },
    }, '⠿');
    const secs = item.seconds > 0 ? `${item.seconds}s` : item.content.kind === 'group' ? 'per its items' : 'until done';
    const size = item.scale !== undefined && item.scale !== 1 ? ` · ${Math.round(item.scale * 100)}%` : '';
    const smooth = item.smoothing !== undefined && item.smoothing !== null ? ` · smoothed ${Math.round(item.smoothing * 100)}%` : '';
    list.append(li);
    li.append(grip,
      h('img', { src: `${path}/preview?v=${thumbVersion}`, alt: '', loading: 'lazy' }),
      h('div', { class: 'what' },
        h('b', {}, contentLabel(item.content)),
        h('small', {}, `${KIND_NAMES[item.content.kind] || item.content.kind}${item.content.font === 'laser' ? ' · laser font' : ''} · ${secs}${size}${smooth}${fxSummary(item.effects)}${item.enabled ? '' : ' · skipped'}`)),
      h('div', { class: 'acts' },
        ppButton(item, group),
        h('button', {
          class: 'switch', role: 'switch', 'aria-checked': String(!!item.enabled),
          title: item.enabled ? 'In the cycle: tap to skip it' : 'Skipped: tap to put it back',
          'aria-label': 'In the cycle',
          onclick: () => act(() => api('PUT', path, Object.assign({}, item, { enabled: !item.enabled }))),
        }, h('span', { class: 'knob' })),
        iconButton('pencil', 'Edit', () => openEditor(item, group)),
        h('button', {
          title: 'Delete',
          onclick: () => { if (confirm('Delete this item?')) act(() => api('DELETE', path)); },
        }, '✕')));
    if (regrip === rowKey(group, item.id)) {
      regrip = null;
      grip.focus();
    }
  });
  if (!items.length) {
    list.append(h('li', { class: 'hint' }, group ? 'Empty: add something for this group to play.' : 'The playlist is empty. Add an item to start the cycle.'));
  }
  if (state.now) renderNow(state.now);
}

function renderItems() {
  renderList($('#items'), state.show.items, null);
}

/** Groups folded up on this browser, remembered across reloads. */
const collapsed = new Set((() => {
  try { return JSON.parse(localStorage.getItem('hrv.collapsed') || '[]'); } catch (e) { return []; }
})());

function setCollapsed(card, fold) {
  card.classList.toggle('collapsed', fold);
  $('.group-head', card).setAttribute('aria-expanded', String(!fold));
  if (fold) collapsed.add(card.dataset.group); else collapsed.delete(card.dataset.group);
  try { localStorage.setItem('hrv.collapsed', JSON.stringify([...collapsed])); } catch (e) { /* private window: not remembered */ }
}

function renderGroups() {
  const box = $('#groups');
  // The editor may be open inside a group card: lift it out of the rebuild, put it back after.
  const ed = $('#editor');
  const parked = box.contains(ed);
  if (parked) $('#tab-playlist').append(ed);
  box.replaceChildren();
  state.show.groups.forEach((g) => {
    const path = `/api/groups/${encodeURIComponent(g.id)}`;
    const slots = state.show.items.filter((i) => i.content.kind === 'group' && i.content.group === g.id).length;
    const settings = h('form', { class: 'row' },
      h('label', {}, 'Name', h('input', { name: 'name', value: g.name, required: true })),
      h('label', { class: 'chk' }, h('input', { name: 'shuffle', type: 'checkbox', checked: g.shuffle }), 'Shuffle'),
      h('button', {}, 'Save'));
    settings.addEventListener('submit', (ev) => {
      ev.preventDefault();
      act(() => api('PUT', path, { name: settings.elements.name.value, shuffle: settings.shuffle.checked }), 'Saved');
    });
    const list = h('ol', { class: 'items' });
    const card = h('div', { class: 'card group-card' + (collapsed.has(g.id) ? ' collapsed' : ''), 'data-group': g.id });
    const n = g.items.length;
    card.append(
      h('div', { class: 'group-top' }, h('button', {
        type: 'button',
        class: 'group-head',
        'aria-expanded': String(!collapsed.has(g.id)),
        onclick: () => setCollapsed(card, !card.classList.contains('collapsed')),
      },
        h('span', { class: 'chev' }, '▾'),
        h('h3', {}, g.name),
        h('small', {}, `${n} item${n === 1 ? '' : 's'} · ${slots ? `in the cycle ${slots}×` : 'not in the cycle yet'}`)),
      groupButton(g.id)),
      settings,
      list,
      h('div', { class: 'row' },
        h('button', { class: 'accent', onclick: () => openEditor(null, g.id) }, '+ Add to group'),
        h('button', {
          onclick: () => act(() => api('POST', '/api/items', { seconds: 0, content: { kind: 'group', group: g.id, count: 1 } }), 'Added to the cycle'),
        }, '+ Slot in cycle'),
        h('button', { onclick: () => { if (confirm(`Delete group ${g.name}?`)) act(() => api('DELETE', path)); } }, 'Delete group')));
    box.append(card);
    renderList(list, g.items, g.id);
  });
  if (parked) {
    const card = editingGroup && box.querySelector(`[data-group="${CSS.escape(editingGroup)}"]`);
    if (card) card.append(ed);
    else closeEditor();
  }
}

/** "Smoothed %" when an item leaves it unset: as `Content::default_smoothing` (source/mod.rs). */
function defaultSmoothing({ kind, name }) {
  if (kind === 'animation') return state.animation_smoothings[state.animations.indexOf(name)] ?? 0;
  return { svg: 0, trace: 0, marquee: 50 }[kind] ?? 100;
}

/** What the editor's kind (and animation) is, for `defaultSmoothing`. */
function editorKind() {
  const f = $('#editor').elements;
  return { kind: f.kind.value, name: f.name && f.name.value };
}

/** The editor's smoothing (0 to 1), or undefined when it's the kind's own: the item then
 *  follows its kind's. */
function editorSmoothing() {
  const f = $('#editor').elements;
  const raw = f.smoothing.value.trim();
  const pct = Math.min(100, Math.max(0, Math.round(Number(raw))));
  return raw === '' || Number.isNaN(pct) || pct === defaultSmoothing(editorKind()) ? undefined : pct / 100;
}

// New items show for 5 s; marquees, boards, traces and groups run until they're done.
const DEFAULT_SECONDS = { text: 5, marquee: 0, cw: 0, pings: 20, countdown: 5, leaders: 0, leaderboard: 0, svg: 5, ilda: 0, trace: 0, animation: 5, pattern: 5, group: 0, proprioception: 0, radio: 15, api: 8 };

/** What each animation is, for the editor and Take tab. */
const ANIMATION_NOTES = {
  tower: 'radio tower with rippling waves', rain: 'digital rain', pong: 'computer vs computer pong',
  static: 'TV full of static', scanlines: 'rolling CRT scanlines with glitches',
  lissajous: 'oscilloscope figure turning continuously', spectrum: 'spectrum analyzer with a frequency hopper',
  docking: 'Cobra docking at a spinning Coriolis station',
  snow: 'static over the whole field', dancer: 'the spinning dancer illusion: which way is she turning?',
  headroom: '80s CG talking head with a stutter',
  lightcycles: 'light cycles racing on a grid until one derezzes',
  rickroll: 'a crooner in shades and a trench coat dances under an archway (5 s loop)',
  smith: 'Smith chart: four antennas\' impedance sweeps draw in (20 s for all four)',
  scope: 'oscilloscope medley: each of the waveforms below for 3 s (21 s)',
  sine: 'oscilloscope: a clean sine, drifting slowly',
  am: 'oscilloscope: AM, the carrier swelling and shrinking',
  fm: 'oscilloscope: FM, cycles bunching and spreading',
  bpsk: 'oscilloscope: BPSK, the carrier flipping phase',
  'two-tone': 'oscilloscope: SSB two-tone test, two tones beating',
  keying: 'oscilloscope: CW keying, carrier bursts with soft edges',
  fsk: 'oscilloscope: FSK, hopping between two tones',
  ft8: 'world map: FT8 contacts arcing back and forth between DX stations',
};
/** What the editor is working on: the item (null = new) and its list (group id, null = playlist). */
let editing = null;
let editingGroup = null;

function options(values, selected, labels) {
  return values.map((v, i) => h('option', { value: v, selected: v === selected }, labels ? labels[i] : v));
}

// ---- letter height and scroll speed, per item ----

/** Letters a second for a scroll speed and capital height (the font averages 0.94 × height wide). */
const lettersPerSecond = (speed, height) => speed / (0.94 * height);

/** A slider over a percentage of the configured default; `describe` says what a value means. */
function lookSlider(name, label, pct, min, max, describe, step) {
  const out = h('b', {});
  const input = h('input', { type: 'range', name, min, max, step: step || 5, value: pct });
  const show = () => { out.textContent = describe(Number(input.value)); };
  input.addEventListener('input', show);
  show();
  return h('label', { class: 'look' }, h('span', {}, label, ' ', out), input);
}

const pctOf = (value, base) => (value === null || value === undefined ? 100 : Math.round((value / base) * 100));
const sizeNote = (pct) => `${pct}%${pct === 100 ? ' (default)' : ''}`;

/** Vertical position: 100 = top (the default), 0 = bottom; the middle of the text, in between. */
function placeSlider(c) {
  const pct = c.y === null || c.y === undefined ? 100 : Math.round(((c.y + 0.9) / 1.8) * 100);
  return lookSlider('look_y', 'Vertical position', Math.min(100, Math.max(0, pct)), 0, 100,
    (v) => (v === 100 ? 'top (default)' : v === 50 ? 'middle' : v === 0 ? 'bottom' : `${v}% up`));
}

function heightSlider(c) {
  return lookSlider('look_height', 'Letter height', pctOf(c.height, state.text.height), 25, 250, sizeNote);
}

function speedSlider(c, ticker) {
  const base = ticker ? state.text.ticker_speed : state.text.speed;
  // Letters a second depend on letter height: the editor's height slider if there is one
  // (board tickers scroll at 3/4 of the normal height).
  const height = () => {
    if (ticker) return state.text.height * 0.75;
    const el = $('#editor').elements.look_height;
    return el ? (state.text.height * Number(el.value)) / 100 : (c.height || state.text.height);
  };
  return lookSlider('look_speed', ticker ? 'Ticker speed' : 'Scroll speed', pctOf(c.speed, base), 25, 400,
    (pct) => `≈ ${lettersPerSecond((base * pct) / 100, height()).toFixed(1)} letters/s${pct === 100 ? ' (default)' : ''}`);
}

/** The editor's vertical position: null = top (default), else the text's middle. */
function placeValue() {
  const el = $('#editor').elements.look_y;
  if (!el || Number(el.value) === 100) return null;
  return -0.9 + (1.8 * Number(el.value)) / 100;
}

/** The editor's slider value as an override, or null to follow the default. */
function lookValue(name, base) {
  const el = $('#editor').elements[name];
  if (!el) return null;
  const pct = Number(el.value);
  return pct === 100 ? null : (base * pct) / 100;
}

/** Kinds that draw text, which can each pick the font they're drawn in. */
const FONT_KINDS = new Set(['text', 'marquee', 'cw', 'countdown', 'leaders', 'leaderboard', 'api']);

/** The font switch for a text-drawing kind: the item's own choice, or for a new item the
 *  config's default. */
function fontField(kind, c) {
  if (!FONT_KINDS.has(kind)) return [];
  const chosen = (c && c.font) || state.text.font || 'hershey';
  const option = (value, label, note) => h('label', { class: 'chk', title: note },
    h('input', { type: 'radio', name: 'font', value, checked: chosen === value, onchange: updatePreview }), label);
  return [h('fieldset', { class: 'font-switch' }, h('legend', {}, 'Font'),
    option('hershey', 'Hershey', 'Classic Hershey Roman, with lowercase'),
    option('laser', 'Laser', 'Capitals only, quicker to scan: higher refresh rate, less flicker'),
    option('script', 'Script', 'Cursive: each word one smooth stroke, so the beam hardly blanks. Write it in lower case: capitals don\'t join on'))];
}

function kindFields(kind, c) {
  c = c || {};
  const ev = state.show.events, bd = state.show.boards;
  switch (kind) {
    case 'text':
      return [h('label', {}, 'Text (| or a new line starts a new line)', h('textarea', { name: 'text', required: true }, c.text || '')),
        heightSlider(c), placeSlider(c)];
    case 'marquee':
      return [h('label', {}, 'Scrolling text', h('input', { name: 'text', required: true, value: c.text || '' })),
        heightSlider(c), speedSlider(c, false), placeSlider(c)];
    case 'pings': {
      if (!svgs().length) return [h('p', { class: 'hint' }, 'No drawings yet: upload the floorplan on the Media tab.')];
      const list = h('div', { class: 'marks' });
      const add = h('button', { type: 'button' }, '+ Add a mark');
      const grow = () => { add.disabled = list.children.length >= MAX_MARKS; };
      add.onclick = () => { list.append(markRow({ marker: 'fox', x: 0.5, y: 0.5 }, grow)); grow(); updatePreview(); drawMarkMaps(); };
      list.append(...pingsMarks(c).map((m) => markRow(m, grow)));
      grow();
      const mapSel = h('select', { name: 'file', onchange: loadMarkMap }, options(svgs(), c.file));
      mapPlans.clear();
      setTimeout(loadMarkMap);
      return [h('label', {}, 'Map (a closed outline, e.g. the venue floorplan)', mapSel),
        h('small', {}, 'A ping pops up every 1.5–2 s, the foxes and decoys taking turns: a fox at its spot, a decoy anywhere inside the outline. The shield and dot stay drawn.'),
        h('fieldset', { class: 'fx' }, h('legend', {}, 'Marks on the map'), list, h('div', { class: 'row' }, add),
          h('small', {}, 'Tap or drag on a mark\'s map to place it. It only shows here until you save. A name lets the scorekeeping find a mark later (PUT /api/marks/{name}): move a fox, or switch it off once found.'))];
    }
    case 'cw':
      return [h('label', {}, 'Text to send', h('input', { name: 'text', required: true, value: c.text || '', placeholder: 'CQ CQ DE K0HRV' })),
        h('label', {}, 'Speed (WPM)', h('input', { name: 'wpm', type: 'number', min: 5, max: 60, step: 1, value: c.wpm || 15 }),
          h('small', {}, 'standard timing (PARIS): one dit = 1.2 / WPM seconds'))];
    case 'svg':
      return svgs().length
        ? [h('label', {}, 'Drawing', h('select', { name: 'file' }, options(svgs(), c.file)))]
        : [h('p', { class: 'hint' }, 'No drawings yet: upload one on the Media tab.')];
    case 'ilda':
      return ilds().length
        ? [h('label', {}, 'ILDA file', h('select', { name: 'file' }, options(ilds(), c.file))),
          h('label', {}, 'Frames a second', h('input', { name: 'fps', type: 'number', min: 1, max: 120, step: 1, value: c.fps || 30 }),
            h('small', {}, 'ILDA files don\'t say how fast they play; 30 is common. Seconds 0 = one pass through, then on.'))]
        : [h('p', { class: 'hint' }, 'No ILDA files yet: upload a .ild on the Media tab.')];
    case 'pattern':
      return [h('label', {}, 'Pattern', h('select', { name: 'name' }, options(state.patterns, c.name)))];
    case 'animation':
      return [h('label', {}, 'Animation', h('select', { name: 'name' },
        options(state.animations, c.name, state.animations.map((a) => `${a} — ${ANIMATION_NOTES[a] || ''}`))))];
    case 'trace':
      return svgs().length
        ? [h('label', {}, 'Drawing', h('select', { name: 'file' }, options(svgs(), c.file))),
          h('label', {}, 'Seconds to draw it (then it holds 2.5 s)', h('input', { name: 'trace_seconds', type: 'number', min: 1, step: 0.5, value: c.seconds || 8 }))]
        : [h('p', { class: 'hint' }, 'No drawings yet: upload one on the Media tab.')];
    case 'countdown':
      return ev.length
        ? [h('label', {}, 'Event', h('select', { name: 'event' }, options(ev.map((e) => e.id), c.event, ev.map((e) => e.name)))),
          h('label', {}, 'Shown after it ends', h('input', { name: 'after_text', value: c.after_text || 'COMPLETE' }))]
        : [h('p', { class: 'hint' }, 'No events yet: add one on the Events tab.')];
    case 'leaders':
      return bd.length
        ? [h('label', {}, 'Board', h('select', { name: 'board' }, options(bd.map((b) => b.id), c.board, bd.map((b) => b.title)))),
          h('div', { class: 'row' },
            h('label', {}, 'Top places', h('input', { name: 'top', type: 'number', min: 1, max: 10, value: c.top || 3 }),
              h('small', {}, 'the same leaders every visit')),
            h('label', {}, 'Style', h('select', { name: 'style' },
              options(['auto', 'pages', 'ticker'], c.style || 'auto', ['Auto: scroll if names are long', 'Pages', 'Ticker (scrolls)'])))),
          h('label', {}, 'Seconds per page', h('input', { name: 'page_seconds', type: 'number', min: 1, step: 0.5, value: c.page_seconds || 3 })),
          speedSlider(c, true)]
        : [h('p', { class: 'hint' }, 'No boards yet: add one on the Boards tab.')];
    case 'leaderboard':
      return bd.length
        ? [h('label', {}, 'Board', h('select', { name: 'board' }, options(bd.map((b) => b.id), c.board, bd.map((b) => b.title)))),
          h('div', { class: 'row' },
            h('label', {}, 'Order', h('select', { name: 'order' },
              options(['rank', 'alpha'], c.order || 'rank', ['By rank, best first', 'Alphabetical, with places']))),
            h('label', {}, 'Places per visit',
              h('input', { name: 'per_visit', type: 'number', min: 1, max: 50, value: c.per_visit || 5 }),
              h('small', {}, 'the next visit continues from there'))),
          h('div', { class: 'row' },
            h('label', {}, 'Style', h('select', { name: 'style' },
              options(['auto', 'pages', 'ticker'], c.style || 'auto', ['Auto: scroll if names are long', 'Pages', 'Ticker (scrolls)'])))),
          h('div', { class: 'row' },
            h('label', {}, 'Lines per page', h('input', { name: 'per_page', type: 'number', min: 1, max: 4, value: c.per_page || 1 })),
            h('label', {}, 'Seconds per page', h('input', { name: 'page_seconds', type: 'number', min: 1, step: 0.5, value: c.page_seconds || 3 }))),
          speedSlider(c, true)]
        : [h('p', { class: 'hint' }, 'No boards yet: add one on the Boards tab.')];
    case 'group': {
      const gs = state.show.groups;
      return gs.length
        ? [h('label', {}, 'Group', h('select', { name: 'group' }, options(gs.map((g) => g.id), c.group, gs.map((g) => g.name)))),
          h('label', {}, 'Items to play each time round', h('input', { name: 'count', type: 'number', min: 1, max: 10, value: c.count || 1 }))]
        : [h('p', { class: 'hint' }, 'No groups yet: add one on the Groups tab.')];
    }
    case 'proprioception': {
      const d = (k, v) => (c[k] ?? v);
      const num = (name, label, value, hint, attrs = {}) => h('label', {}, label,
        h('input', { name, type: 'number', min: 0, step: 'any', value, ...attrs }), hint ? h('small', {}, hint) : '');
      return [
        h('p', { class: 'hint' }, 'The show\'s own health on the wall. In the cycle for a while after startup, then only when a check below '
          + 'crosses its line: it cuts in for one pass, and the item it interrupted carries on. 0 turns a check off.'),
        h('div', { class: 'row' },
          num('intro_minutes', 'In the cycle for (minutes)', d('intro_minutes', 30), 'after startup; 0 = alerts only'),
          num('renotify_minutes', 'Remind every (minutes)', d('renotify_minutes', 10), 'while a check stays failing; 0 = once')),
        h('div', { class: 'row' },
          num('temp_c', 'CPU hot at (°C)', d('temp_c', 75), 'a Pi slows itself down at 80'),
          h('label', { class: 'chk' }, h('input', { name: 'power', type: 'checkbox', checked: d('power', true) }), 'Under-voltage (a dip in the last 10 min)')),
        h('div', { class: 'row' },
          h('label', {}, 'Network', h('select', { name: 'network' },
            options(['any', 'wired', 'wifi', 'off'], d('network', 'any'), ['Any connection', 'Wired', 'Wi-Fi', 'Not watched'])),
          h('small', {}, 'no address for 30 s or more')),
          num('feed_minutes', 'Score feed quiet after (minutes)', d('feed_minutes', 0), 'board or mark posts from a script; 0 = no feed expected')),
        h('div', { class: 'row' },
          num('password_failures', 'Bad passwords in a row', d('password_failures', 5), '', { step: 1 }),
          num('disk_percent', 'Disk full at (%)', d('disk_percent', 90), '', { max: 100 }),
          num('memory_percent', 'Memory used at (%)', d('memory_percent', 90), '', { max: 100 })),
        h('div', { class: 'row' },
          num('page_seconds', 'Seconds per page', d('page_seconds', 3), 'two lines a page', { min: 1 }),
          h('label', { class: 'chk' }, h('input', { name: 'radio', type: 'checkbox', checked: d('radio', true) }), 'Radio receiver down (when Radio items need it)')),
      ];
    }
    case 'radio': {
      const d = (k, v) => (c[k] ?? v);
      const groups = state.show.groups;
      const scan = h('select', { name: 'scan' }, options(['', ...groups.map((g) => g.id)], c.scan || '', ['One frequency', ...groups.map((g) => `Strongest of ${g.name}`)]));
      const fixed = h('div', { class: 'row' },
        h('label', {}, 'Name on the wall', h('input', { name: 'radio_name', value: d('name', 'SIMPLEX'), maxlength: 16 })),
        h('label', {}, 'Frequency (MHz)', h('input', { name: 'freq_mhz', type: 'number', min: 24, max: 1766, step: 0.001, value: d('freq_mhz', 146.52), required: true })));
      const breakIn = h('fieldset', { class: 'fx' }, h('legend', {}, 'Break in'),
        h('label', { class: 'chk' }, h('input', { name: 'break_in', type: 'checkbox', checked: d('break_in', false) }),
          'Cut in over the playlist when this channel comes alive (below self-check alerts; the item it covers carries on after)'),
        h('div', { class: 'row' },
          h('label', {}, 'After quiet (minutes)', h('input', { name: 'quiet_minutes', type: 'number', min: 0, max: 1440, step: 'any', value: d('quiet_minutes', 5) }),
            h('small', {}, '0 = every transmission')),
          h('label', {}, 'Once keyed for (s)', h('input', { name: 'min_seconds', type: 'number', min: 0, max: 30, step: 'any', value: d('min_seconds', 1) }),
            h('small', {}, 'skips kerchunks'))),
        h('div', { class: 'row' },
          h('label', {}, 'Hang after (s)', h('input', { name: 'hang_seconds', type: 'number', min: 0, max: 60, step: 'any', value: d('hang_seconds', 3) })),
          h('label', {}, 'At most (s)', h('input', { name: 'max_seconds', type: 'number', min: 5, max: 600, step: 'any', value: d('max_seconds', 60) }))));
      const show = () => { fixed.hidden = breakIn.hidden = !!scan.value; };
      scan.addEventListener('change', show);
      show();
      return [
        h('p', { class: 'hint' }, 'A channel the RTL-SDR hears, drawn live. Needs [sdr] enabled in the config. Channels too far apart '
          + 'to hear at once are scanned in turn; the slide on the wall holds the receiver on its own.'),
        h('label', {}, 'Channel', scan, h('small', {}, 'Strongest: picked each time this comes on from the frequencies in that group\'s slides (the ones in the cycle), '
          + 'skipping the last three shown')),
        fixed,
        h('div', { class: 'row' },
          h('label', {}, 'Style', h('select', { name: 'radio_style' },
            options(['meter', 'spectrum', 'keying'], d('style', 'meter'), ['S-meter (corners count S-units)', 'Spectrum trace', 'Keying trace (Morse, voice)']))),
          h('label', {}, 'Squelch (dB over the noise)', h('input', { name: 'open_db', type: 'number', min: 3, max: 40, step: 1, value: d('open_db', 10) }),
            h('small', { id: 'radio-live' }, 'no receiver reading'))),
        h('label', { class: 'chk' }, h('input', { name: 'sstv', type: 'checkbox', checked: d('sstv', false) }),
          'Watch for SSTV: a picture starting shows its mode (ROBOT 36, MARTIN M1…) on the slide'),
        breakIn,
      ];
    }
    case 'api': {
      const d = (k, v) => (c[k] ?? v);
      const pick = h('div', { id: 'api-pick', class: 'api-pick' });
      const values = h('div', { id: 'api-values' }, apiValueRow(1, d('path', ''), c.decimals), (c.more || []).map((v, i) => apiValueRow(i + 2, v.path, v.decimals)));
      values.firstChild.classList.add('on');
      const start = h('select', {}, h('option', { value: '' }, 'My own API'), API_STARTS.map((s, i) => h('option', { value: i }, s.name)));
      start.onchange = () => { if (start.value !== '') apiStart(API_STARTS[start.value], go); };
      const go = h('button', { type: 'button' }, 'Fetch');
      go.onclick = () => apiFetch(go, pick);
      return [
        h('p', { class: 'hint' }, 'Live values from any web API. Paste its address, press Fetch, and click the values to put on the wall. '
          + 'For team scores, use Live scores on the Boards tab instead.'),
        c.url ? null : h('label', {}, 'Start from', start),
        h('label', {}, 'URL (http or https, answering JSON or plain text)',
          h('input', { name: 'api_url', type: 'url', value: d('url', ''), required: true, placeholder: 'https://api.open-meteo.com/v1/forecast?latitude=42.89&longitude=-78.88&current=temperature_2m' }),
          h('small', { id: 'api-live' }, '')),
        h('label', {}, 'Headers, one a line (an API key, say)',
          h('textarea', { name: 'api_headers', rows: 2, placeholder: 'X-Api-Key: …' }, (c.headers || []).join('\n'))),
        h('div', { class: 'row' }, go),
        pick,
        h('div', {}, 'Values (a click above fills in the marked one)', values,
          h('button', { type: 'button', class: 'small', onclick: apiAddValue }, '+ Another value'),
          h('small', {}, ' [0] is the first in a list, [-1] the last, [*] every one; a list on its own reads as how many. Decimals rounds a number.')),
        h('label', {}, 'Text ({1} is the first value, {2} the second; | or a new line starts a new line)',
          h('textarea', { name: 'api_text', rows: 2 }, d('text', '{}')),
          h('small', {}, 'with no {1}, the values get a line each under the text')),
        h('label', { class: 'chk' }, h('input', { name: 'api_scroll', type: 'checkbox', checked: !!c.scroll }), 'Scroll across once (for headlines and other long text; set seconds to 0)'),
        h('label', {}, 'Fetch every (seconds)', h('input', { name: 'api_every', type: 'number', min: 15, max: 86400, step: 1, value: d('every_seconds', 300) }),
          h('small', {}, 'free APIs limit how often; 300 = every 5 minutes')),
      ];
    }
    default:
      return [];
  }
}

/** The editor's headers, one per non-empty line. */
function apiHeaders() {
  const el = $('#editor').elements.api_headers;
  return el ? el.value.split('\n').map((x) => x.trim()).filter(Boolean) : [];
}

/** Ready-made public feeds that need no key: [path, decimals] for each value. */
const API_STARTS = [
  { name: 'Space weather: Kp index', url: 'https://services.swpc.noaa.gov/products/noaa-planetary-k-index.json', values: [['[-1].Kp', 1]], text: 'KP INDEX|{1}', every: 900 },
  { name: 'Space weather: solar flux', url: 'https://services.swpc.noaa.gov/products/summary/10cm-flux.json', values: [['[0].flux', 0]], text: 'SOLAR FLUX|{1}', every: 1800 },
  { name: 'Space weather: NOAA storm scales', url: 'https://services.swpc.noaa.gov/products/noaa-scales.json', values: [['["0"].R.Scale', null], ['["0"].S.Scale', null], ['["0"].G.Scale', null]], text: 'SPACE WX|R{1} S{2} G{3}', every: 900 },
  { name: 'Earth weather (set your latitude and longitude)', url: 'https://api.open-meteo.com/v1/forecast?latitude=36.17&longitude=-115.14&current=temperature_2m,wind_speed_10m&temperature_unit=fahrenheit&wind_speed_unit=mph', values: [['current.temperature_2m', 0], ['current.wind_speed_10m', 0]], text: '{1} F|WIND {2} MPH', every: 900 },
  { name: 'Earthquakes: latest over 4.5', url: 'https://earthquake.usgs.gov/earthquakes/feed/v1.0/summary/4.5_day.geojson', values: [['features[0].properties.mag', 1], ['features[0].properties.place', null]], text: 'M{1}|{2}', scroll: true, every: 600 },
  { name: 'Security: internet threat level', url: 'https://isc.sans.edu/api/infocon?json', values: [['status', null]], text: 'INFOCON|{1}', every: 1800 },
  { name: 'Security: critical advisories', url: 'https://api.github.com/advisories?per_page=2&severity=critical', values: [['[*].summary', null]], text: 'CRITICAL: {1}', scroll: true, every: 1800 },
];

/** Fills the editor from a ready-made feed and fetches it. */
function apiStart(s, go) {
  const f = $('#editor');
  f.elements.api_url.value = s.url;
  f.elements.api_text.value = s.text;
  f.elements.api_every.value = s.every;
  f.elements.api_scroll.checked = !!s.scroll;
  if (s.scroll && f.elements.seconds) f.elements.seconds.value = 0;
  $('#api-values').replaceChildren(...s.values.map(([path, dec], i) => apiValueRow(i + 1, path, dec)));
  $('#api-values').firstChild.classList.add('on');
  go.click();
}

/** One of a slide's values: its number in the text, path and decimals. */
function apiValueRow(n, path, decimals) {
  const row = h('div', { class: 'api-value' },
    h('code', {}, `{${n}}`),
    h('input', { 'data-f': 'path', value: path || '', placeholder: 'current.temperature_2m', 'aria-label': `Value ${n}: its path in the answer` }),
    h('input', { 'data-f': 'dec', type: 'number', min: 0, max: 6, step: 1, value: String(decimals ?? ''), placeholder: 'decimals', 'aria-label': `Value ${n}: decimals` }),
    n > 1 ? h('button', { type: 'button', class: 'small', title: 'Remove this value', onclick: () => apiDropValue(row) }, '✕') : null);
  row.addEventListener('focusin', () => apiMark(row));
  return row;
}

/** Makes a value the one a click in the answer fills in. */
function apiMark(row) {
  if (!row.isConnected) return;
  $$('.api-value').forEach((x) => x.classList.toggle('on', x === row));
  const path = $('[data-f=path]', row).value.trim();
  $$('.api-leaf').forEach((x) => x.classList.toggle('on', x.dataset.path === path));
}

function apiAddValue() {
  const rows = $$('.api-value');
  if (rows.length >= 8) { toast('A slide takes 8 values at most'); return; }
  const n = rows.length + 1;
  const row = apiValueRow(n, '', null);
  $('#api-values').append(row);
  // Its place in the text, unless there's one already.
  const text = $('#editor').elements.api_text;
  if (/\{1?\}/.test(text.value) && !text.value.includes(`{${n}}`)) text.value += `|{${n}}`;
  apiMark(row);
  updatePreview();
}

/** Takes a value out; the ones after it move down a number, in the text too. */
function apiDropValue(row) {
  const gone = $$('.api-value').indexOf(row) + 1;
  const left = apiValues().filter((_, i) => i !== gone - 1);
  const text = $('#editor').elements.api_text;
  text.value = text.value
    .replace(new RegExp(`\\s*[|\\n]?[ \\t]*\\{${gone}\\}`, 'g'), '')
    .replace(/\{(\d+)\}/g, (m, k) => (Number(k) > gone ? `{${k - 1}}` : m));
  $('#api-values').replaceChildren(...left.map((v, i) => apiValueRow(i + 1, v.path, v.decimals)));
  apiMark($('.api-value'));
  updatePreview();
}

function apiValues() {
  return $$('#api-values .api-value').map((row) => {
    const dec = $('[data-f=dec]', row).value;
    return { path: $('[data-f=path]', row).value.trim(), decimals: dec === '' ? null : Math.max(0, Math.min(6, Math.round(Number(dec)))) };
  });
}

/** A path step for a key: `.key`, or `["key"]` when it isn't a plain name. */
function pathKey(base, key) {
  if (/^[A-Za-z_][A-Za-z0-9_-]*$/.test(key)) return base ? `${base}.${key}` : key;
  return `${base}["${key}"]`;
}

/** Every value in an answer, as [path, shown, isList]; a list also as how many it holds. */
function apiLeaves(v, path, out) {
  if (out.length >= 400) return out;
  if (Array.isArray(v)) {
    out.push([path, `${v.length} in the list`, true]);
    v.slice(0, 50).forEach((x, i) => apiLeaves(x, `${path}[${i}]`, out));
  } else if (v && typeof v === 'object') {
    for (const [k, x] of Object.entries(v)) if (!k.includes('"')) apiLeaves(x, pathKey(path, k), out);
  } else {
    out.push([path, v === null ? 'null' : String(v), false]);
  }
  return out;
}

async function apiFetch(btn, pick) {
  const f = $('#editor');
  btn.disabled = true;
  pick.replaceChildren(h('small', {}, 'fetching…'));
  try {
    const r = await api('POST', '/api/fetch', { url: f.elements.api_url.value, headers: apiHeaders() });
    if (!r.ok) { pick.replaceChildren(h('small', {}, `failed: ${r.error}`)); return; }
    if (r.text !== undefined) {
      pick.replaceChildren(h('small', {}, 'Plain text, not JSON: the slide shows its first line (leave the path empty).'), h('pre', {}, r.text.slice(0, 600)));
      $('.api-value [data-f=path]').value = '';
      updatePreview();
      return;
    }
    const leaves = apiLeaves(r.json, '', []);
    const current = $('.api-value.on [data-f=path]').value.trim();
    const rows = leaves.map(([path, shown, list]) => {
      const row = h('button', { type: 'button', class: 'api-leaf' + (path === current ? ' on' : ''), 'data-path': path, title: list ? 'shows how many' : null },
        h('code', {}, path || '(whole answer)'), h('span', {}, shown.length > 60 ? shown.slice(0, 60) + '…' : shown));
      row.onclick = () => {
        const to = $('.api-value.on') || $('.api-value');
        $('[data-f=path]', to).value = path;
        apiMark(to);
        updatePreview();
      };
      return row;
    });
    pick.replaceChildren(h('small', {}, `${leaves.length >= 400 ? 'The first 400 values' : 'Every value'} in the answer: click the one to show.`), ...rows);
    updatePreview();
  } catch (e) {
    pick.replaceChildren(h('small', {}, e.message));
  } finally {
    btn.disabled = false;
  }
}

/** How the background fetch of the editor's URL is going. */
function apiLive(rows) {
  const out = document.getElementById('api-live');
  if (!out) return;
  const url = $('#editor').elements.api_url.value.trim();
  const r = (rows || []).find((x) => x.url === url);
  if (!r) { out.textContent = url ? 'not fetched in the background yet (starts once the item is saved, enabled)' : ''; return; }
  const ago = r.ok_secs === null || r.ok_secs === undefined ? null : r.ok_secs < 90 ? `${r.ok_secs} s ago` : `${Math.round(r.ok_secs / 60)} min ago`;
  out.textContent = r.error ? `failing: ${r.error}${ago ? ` (last good ${ago})` : ''}` : ago ? `fetched ${ago}, every ${fmtSecs(r.every)}` : 'fetching…';
}

/** The receiver's reading for the channel open in the editor, to set its squelch by. */
function radioLive(radio) {
  const out = document.getElementById('radio-live');
  if (!out) return;
  const f = $('#editor');
  const hz = Math.round(Number(f.elements.freq_mhz && f.elements.freq_mhz.value) * 1000) * 1000;
  if (!radio) { out.textContent = 'receiver off ([sdr] enabled = false)'; return; }
  const st = radio.status || {};
  if (st.state !== 'running') { out.textContent = st.state === 'down' ? `receiver down: ${st.detail}` : `receiver ${st.state}`; return; }
  const heard = (radio.channels || []).filter((x) => x.measured);
  if (f.elements.scan && f.elements.scan.value) {
    const top = heard.map((x) => [x.steady - x.floor, x.hz]).sort((a, b) => b[0] - a[0]).slice(0, 5);
    out.textContent = top.length ? `heard: ${top.map(([db, at]) => `${(at / 1e6).toFixed(3)} ${Math.max(0, db).toFixed(0)} dB`).join(' · ')}` : 'scanning…';
    return;
  }
  const ch = heard.find((x) => x.hz === hz);
  if (!ch) { out.textContent = 'not listened to yet (save the item to add it)'; return; }
  out.textContent = `now ${(ch.level - ch.floor).toFixed(0)} dB over the noise${ch.open ? ' · OPEN' : ''}${ch.sstv ? ` · last SSTV: ${ch.sstv}` : ''}`;
}

/** The editor's content, with the font chosen for kinds that draw text. */
function collectContent() {
  const c = collectKindContent();
  const font = $('#editor').querySelector('input[name="font"]:checked');
  if (FONT_KINDS.has(c.kind) && font) c.font = font.value;
  return c;
}

// ---- map marks (pings) ----

const MAX_MARKS = 16;
const MARKERS = [['shield', 'Club shield'], ['dot', 'Dot'], ['decoy', 'Decoy'], ['fox', 'Fox']];

/** A map item's marks; an item without a list stands for its booth mark, if any, and a decoy. */
function pingsMarks(c) {
  if (c.marks) return c.marks;
  return [...(c.booth ? [Object.assign({ marker: 'shield' }, c.booth)] : []), { marker: 'decoy', x: 0.5, y: 0.5 }];
}

/** One mark's controls: what it is, a name, on/off, and where (not for a decoy: it's random). */
function markRow(m, changed) {
  const onSwitch = h('button', {
    type: 'button', class: 'switch', role: 'switch', 'data-f': 'on', 'aria-checked': String(m.on !== false), 'aria-label': 'On the map',
  }, h('span', { class: 'knob' }));
  const sayOn = () => {
    onSwitch.title = onSwitch.getAttribute('aria-checked') === 'true'
      ? 'On the map: tap to take it off (a fox found, or not on the air yet)' : 'Off the map: not drawn, no pings. Tap to put it back';
  };
  sayOn();
  onSwitch.onclick = () => {
    onSwitch.setAttribute('aria-checked', String(onSwitch.getAttribute('aria-checked') !== 'true'));
    sayOn();
    drawMarkMaps();
    updatePreview();
  };
  const pct = (v) => Math.round((v === undefined ? 0.5 : v) * 100);
  const kind = h('select', { 'data-f': 'marker' }, ...MARKERS.map(([v, l]) => h('option', { value: v, selected: v === m.marker }, l)));
  // Placed by tapping its map; the position rides in two hidden fields.
  const x = h('input', { type: 'hidden', 'data-f': 'x', value: pct(m.x) });
  const y = h('input', { type: 'hidden', 'data-f': 'y', value: pct(m.y) });
  const pad = h('div', { class: 'mark-map' });
  const at = h('div', { class: 'mark-at' }, pad, x, y);
  [x, y].forEach((el) => el.addEventListener('input', drawMarkMaps));
  const drop = h('button', { type: 'button', class: 'mark-drop', title: 'Remove this mark', 'aria-label': 'Remove this mark' }, '×');
  const row = h('div', { class: 'mark' },
    h('div', { class: 'mark-head' },
      kind,
      h('input', { 'data-f': 'name', value: m.name || '', placeholder: 'Name (optional), e.g. Fox 1', maxlength: 40 }),
      onSwitch,
      drop),
    at);
  drop.onclick = () => { row.parentNode.removeChild(row); changed(); updatePreview(); drawMarkMaps(); };
  const show = () => { at.hidden = kind.value === 'decoy'; drawMarkMaps(); };
  kind.addEventListener('change', show);
  at.hidden = kind.value === 'decoy';
  return row;
}

// ---- placing marks by tapping the map (in the panel only: nothing reaches the laser until Save) ----

const SVG_NS = 'http://www.w3.org/2000/svg';
const svgEl = (tag, attrs) => {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs || {})) el.setAttribute(k, v);
  return el;
};
/** Map outlines by file, from the server: `{lo, hi, paths}` in field coordinates. */
const mapPlans = new Map();

/** The map file's plan, fetched once; then every mark row's map is drawn. */
function loadMarkMap() {
  const sel = $('#editor').elements.file;
  const file = sel && sel.value;
  if (!file) return;
  if (!mapPlans.has(file)) {
    mapPlans.set(file, null);
    api('GET', `/api/maps/${encodeURIComponent(file)}`)
      .then((plan) => { mapPlans.set(file, plan); drawMarkMaps(); })
      .catch((e) => { mapPlans.set(file, { error: e.message }); drawMarkMaps(); });
  }
  drawMarkMaps();
}

/** Redraws the map in each (non-decoy) mark row: the outline, the other marks faint, this one
 *  with a crosshair. Tapping or dragging on it moves this mark. */
function drawMarkMaps() {
  const f = $('#editor');
  if (!f.elements.file || f.kind.value !== 'pings') return;
  const plan = mapPlans.get(f.elements.file.value);
  const rows = $$('.marks .mark', f);
  const spot = (row) => {
    const g = (n) => row.querySelector(`[data-f=${n}]`);
    return { x: Number(g('x').value) / 100, y: Number(g('y').value) / 100, kind: g('marker').value, on: g('on').getAttribute('aria-checked') === 'true' };
  };
  for (const row of rows) {
    const pad = row.querySelector('.mark-map');
    if (!pad || pad.parentNode.hidden) continue;
    if (!plan || plan.error) {
      pad.replaceChildren(h('small', {}, plan ? plan.error : 'loading the map…'));
      pad.map = null;
      continue;
    }
    // The outline is drawn once per map; only the marks move, so a drag keeps its element.
    if (!pad.map || pad.map.plan !== plan) pad.map = buildMarkMap(pad, row, plan);
    const { marks, lx, ly, w, ht, m, r } = pad.map;
    const at = (s) => [lx + s.x * w, ly + s.y * ht];
    marks.replaceChildren();
    for (const other of rows) {
      const s = spot(other);
      if (other === row || s.kind === 'decoy') continue;
      const [cx, cy] = at(s);
      marks.append(svgEl('circle', { cx, cy, r: r * 0.6, class: 'mark-other' + (s.on ? '' : ' off') }));
    }
    const [cx, cy] = at(spot(row));
    marks.append(svgEl('line', { x1: lx - m, y1: cy, x2: lx + w + m, y2: cy, class: 'mark-cross' }));
    marks.append(svgEl('line', { x1: cx, y1: ly - m, x2: cx, y2: ly + ht + m, class: 'mark-cross' }));
    marks.append(svgEl('circle', { cx, cy, r, class: 'mark-me' }));
  }
}

/** A row's map: the outline and the placing box, with tap and drag to move the row's mark. */
function buildMarkMap(pad, row, plan) {
  const [lx, ly] = plan.lo, [hx, hy] = plan.hi;
  const w = hx - lx, ht = hy - ly;
  const m = 0.06 * Math.max(w, ht), r = 0.025 * Math.max(w, ht);
  const svg = svgEl('svg', { viewBox: `${lx - m} ${-hy - m} ${w + 2 * m} ${ht + 2 * m}`, class: 'mark-pad' });
  const g = svgEl('g', { transform: 'scale(1,-1)' });
  svg.append(g);
  g.append(svgEl('rect', { x: lx, y: ly, width: w, height: ht, class: 'mark-box' }));
  for (const p of plan.paths) {
    const pts = p.points.map(([a, b]) => `${a},${b}`).join(' ');
    g.append(svgEl(p.closed ? 'polygon' : 'polyline', { points: pts, class: 'mark-outline' }));
  }
  const marks = svgEl('g', {});
  g.append(marks);
  const place = (e) => {
    const pt = new DOMPoint(e.clientX, e.clientY).matrixTransform(g.getScreenCTM().inverse());
    const pct = (v) => Math.round(Math.min(1, Math.max(0, v)) * 100);
    const [xs, ys] = [row.querySelector('[data-f=x]'), row.querySelector('[data-f=y]')];
    xs.value = pct((pt.x - lx) / w);
    ys.value = pct((pt.y - ly) / ht);
    // Updates the slider labels, the maps and the preview.
    xs.dispatchEvent(new Event('input', { bubbles: true }));
    ys.dispatchEvent(new Event('input', { bubbles: true }));
  };
  svg.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    svg.setPointerCapture(e.pointerId);
    place(e);
  });
  svg.addEventListener('pointermove', (e) => { if (svg.hasPointerCapture(e.pointerId)) place(e); });
  pad.replaceChildren(svg);
  return { plan, marks, lx, ly, w, ht, m, r };
}

function collectMarks() {
  return $$('#editor .marks .mark').map((row) => {
    const f = (n) => row.querySelector(`[data-f=${n}]`);
    const m = { marker: f('marker').value, x: Number(f('x').value) / 100, y: Number(f('y').value) / 100 };
    const name = f('name').value.trim();
    if (name) m.name = name;
    if (f('on').getAttribute('aria-checked') !== 'true') m.on = false;
    return m;
  });
}

function collectKindContent() {
  const f = $('#editor');
  const kind = f.kind.value;
  const val = (n) => (f.elements[n] ? f.elements[n].value : '');
  /** A number field; 0 is kept, empty or junk takes the default. */
  const num0 = (n, d) => { const v = Number(val(n)); return val(n) !== '' && Number.isFinite(v) ? Math.max(0, v) : d; };
  switch (kind) {
    case 'text': return { kind, text: val('text'), height: lookValue('look_height', state.text.height), y: placeValue() };
    case 'marquee':
      return {
        kind, text: val('text'),
        height: lookValue('look_height', state.text.height), speed: lookValue('look_speed', state.text.speed), y: placeValue(),
      };
    case 'svg': return { kind, file: val('file') };
    case 'ilda': return { kind, file: val('file'), fps: Number(val('fps')) || 30 };
    case 'pattern': return { kind, name: val('name') };
    case 'cw': return { kind, text: val('text'), wpm: Number(val('wpm')) || 15 };
    case 'pings': return { kind, file: val('file'), marks: collectMarks() };
    case 'animation': return { kind, name: val('name') };
    case 'trace': return { kind, file: val('file'), seconds: Number(val('trace_seconds')) || 8 };
    case 'countdown': return { kind, event: val('event'), after_text: val('after_text') || 'COMPLETE' };
    case 'leaderboard': {
      const pv = Number(val('per_visit'));
      return {
        kind, board: val('board'), per_page: Number(val('per_page')) || 1, page_seconds: Number(val('page_seconds')) || 3,
        per_visit: Number.isFinite(pv) && pv >= 1 ? pv : 5, style: val('style') || 'auto', order: val('order') || 'rank',
        speed: lookValue('look_speed', state.text.ticker_speed),
      };
    }
    case 'leaders':
      return {
        kind, board: val('board'), top: Number(val('top')) || 3, page_seconds: Number(val('page_seconds')) || 3,
        style: val('style') || 'auto', speed: lookValue('look_speed', state.text.ticker_speed),
      };
    case 'group': return { kind, group: val('group'), count: Number(val('count')) || 1 };
    case 'proprioception': {
      const n = (k, d) => { const v = Number(val(k)); return val(k) !== '' && Number.isFinite(v) ? Math.max(0, v) : d; };
      return {
        kind, intro_minutes: n('intro_minutes', 30), renotify_minutes: n('renotify_minutes', 10), temp_c: n('temp_c', 75),
        power: !!(f.elements.power && f.elements.power.checked), network: val('network') || 'any', feed_minutes: n('feed_minutes', 0),
        password_failures: Math.round(n('password_failures', 5)), disk_percent: n('disk_percent', 90),
        memory_percent: n('memory_percent', 90), page_seconds: n('page_seconds', 3),
        radio: !!(f.elements.radio && f.elements.radio.checked),
      };
    }
    case 'radio':
      return {
        kind, ...(val('scan') ? { scan: val('scan') } : {}), name: val('radio_name'), freq_mhz: Number(val('freq_mhz')) || 146.52,
        style: val('radio_style') || 'meter', open_db: Number(val('open_db')) || 10,
        sstv: !!(f.elements.sstv && f.elements.sstv.checked), break_in: !!(f.elements.break_in && f.elements.break_in.checked),
        quiet_minutes: num0('quiet_minutes', 5), min_seconds: num0('min_seconds', 1),
        hang_seconds: num0('hang_seconds', 3), max_seconds: num0('max_seconds', 60),
      };
    case 'api': {
      const [first, ...more] = apiValues();
      return {
        kind, url: val('api_url').trim(), headers: apiHeaders(), path: first.path, decimals: first.decimals, more,
        text: val('api_text') || '{}', scroll: f.elements.api_scroll.checked, every_seconds: Number(val('api_every')) || 300,
      };
    }
    default: return { kind };
  }
}

const updatePreview = debounce(async () => {
  const box = $('#editor-preview');
  const hz = $('#editor-hz');
  refreshEnvelope();
  try {
    const smoothing = editorSmoothing();
    const res = await api('POST', `/api/preview?scale=${editorScale()}${smoothing === undefined ? '' : `&smoothing=${smoothing}`}`, contentWithEffects());
    showSvg(box, await res.blob());
    const r = Number(res.headers.get('x-refresh-hz'));
    const clipped = res.headers.get('x-clipped') === 'true';
    const lasts = Number(res.headers.get('x-duration'));
    const notes = [];
    if (r) notes.push(`≈ ${r} Hz refresh${r < 30 ? ' — will flicker' : ''}`);
    if (lasts) notes.push(`runs ≈ ${fmtSecs(lasts)}${lasts > 180 ? ' (cut at 3:00 in the cycle)' : ''}`);
    if (clipped) notes.push('runs off the edge at this size');
    if (pad.auto && pad.env) notes.push(`smoothed ${padValues().sm}% to suit`);
    if ($('#editor').elements.fx_random.checked && !$('#fx').hidden) notes.push('plus a random effect each run');
    hz.textContent = notes.join('; ');
    hz.style.color = (r && r < 30) || clipped ? 'var(--warn)' : '';
  } catch (e) {
    box.replaceChildren();
    hz.textContent = e.message;
    hz.style.color = 'var(--warn)';
  }
}, 300);

/** The editor's effects, or null when none are set. */
function collectEffects() {
  const f = $('#editor').elements;
  const fx = {
    glitch: f.fx_glitch.checked, tear: f.fx_tear.checked, ripple: f.fx_ripple.checked, scanline: f.fx_scanline.checked, crt: f.fx_crt.checked,
    sparkle: f.fx_sparkle.checked, random: f.fx_random.checked, reveal: f.fx_reveal.value, reveal_seconds: Number(f.fx_seconds.value) || 0,
  };
  const any = fx.glitch || fx.tear || fx.ripple || fx.scanline || fx.crt || fx.sparkle || fx.random || fx.reveal !== 'none';
  return any ? fx : null;
}

function setEffects(fx) {
  const f = $('#editor').elements;
  fx = fx || {};
  f.fx_glitch.checked = !!fx.glitch;
  f.fx_tear.checked = !!fx.tear;
  f.fx_ripple.checked = !!fx.ripple;
  f.fx_scanline.checked = !!fx.scanline;
  f.fx_crt.checked = !!fx.crt;
  f.fx_sparkle.checked = !!fx.sparkle;
  f.fx_random.checked = !!fx.random;
  f.fx_reveal.value = fx.reveal || 'none';
  f.fx_seconds.value = fx.reveal_seconds || 0;
}

/** Content plus effects, as the preview and take endpoints take them. */
function contentWithEffects() {
  const fx = collectEffects();
  return fx ? Object.assign(collectContent(), { effects: fx }) : collectContent();
}

const FX_NAMES = { glitch: 'glitch', tear: 'tear', ripple: 'ripple', scanline: 'scanline', crt: 'CRT', sparkle: 'sparkle', random: 'random' };
function fxSummary(fx) {
  if (!fx) return '';
  const on = Object.keys(FX_NAMES).filter((k) => fx[k]).map((k) => FX_NAMES[k]);
  if (fx.reveal && fx.reveal !== 'none') on.push(fx.reveal);
  return on.length ? ' · ' + on.join(', ') : '';
}

/** The editor's size as a factor (1 = natural size). */
function editorScale() {
  const pct = Number($('#editor').elements.size.value) || 100;
  return Math.min(200, Math.max(10, pct)) / 100;
}

// ---- the editor's Size × Smoothing pad ----
// The refresh rate the content gets at each item size (x, 10–200 %) and smoothing (y,
// 0–100 %), from /api/preview/envelope, colored by band. Its dot is linked both ways with
// the Size % and Smoothed % boxes on its axes.

// `auto`: the smoothing is the editor's to pick (`autoSmooth`), until it's set by hand.
const pad = { env: null, key: null, busy: false, again: false, auto: false };
const SMOOTH_FOR_HZ = 30;
const PAD_SIZES = [10, 200];
const PAD_BANDS = [[30, '--band-green'], [25, '--band-blue'], [20, '--band-amber'], [-Infinity, '--band-red']];
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const snap5 = (v) => Math.round(v / 5) * 5;

/** The editor's size and smoothing in %, as the pad shows them (an empty box: the default). */
function padValues() {
  const f = $('#editor').elements;
  const size = clamp(Number(f.size.value) || 100, ...PAD_SIZES);
  const raw = f.smoothing.value.trim();
  const sm = raw === '' || Number.isNaN(Number(raw)) ? defaultSmoothing(editorKind()) : clamp(Number(raw), 0, 100);
  return { size, sm };
}

/** The charted refresh rate at a size and smoothing (%), between grid points by
 *  interpolating the frame length (1/Hz), which grows about evenly with size. */
function padHz(size, sm) {
  const e = pad.env;
  if (!e) return undefined;
  const at = (axis, v) => {
    const i = clamp((v - axis[0]) / (axis[axis.length - 1] - axis[0]) * (axis.length - 1), 0, axis.length - 1);
    const lo = Math.min(Math.floor(i), axis.length - 2);
    return [Math.max(lo, 0), i - Math.max(lo, 0)];
  };
  const [c, u] = at(e.sizes, size);
  const [r, v] = at(e.smoothings, sm);
  const len = (rr, cc) => 1 / Math.max(e.hz[Math.min(rr, e.hz.length - 1)][Math.min(cc, e.sizes.length - 1)], 1e-3);
  const below = len(r, c) * (1 - u) + len(r, c + 1) * u;
  const above = len(r + 1, c) * (1 - u) + len(r + 1, c + 1) * u;
  return 1 / (below * (1 - v) + above * v);
}

/** For new content: the least smoothing that redraws at 30 Hz at this size: 0 when it's light
 *  enough, 100 when nothing gets there. Of the charted steps (10 %), whose rates are the
 *  show's own, not estimates between them. */
function autoSmooth() {
  if (!pad.auto || !pad.env) return;
  const { size } = padValues();
  const sm = pad.env.smoothings.find((v) => padHz(size, v) >= SMOOTH_FOR_HZ) ?? 100;
  const box = $('#editor').elements.smoothing;
  if (box.value === String(sm)) return;
  box.value = sm;
  placeThumb();
  updatePreview();
}

/** Waits for the chart of what's in the editor now, so a quick Save gets its smoothing too. */
async function autoSmoothed() {
  if (!pad.auto || $('#look-pad').classList.contains('bare')) return;
  for (let i = 0; pad.busy && i < 100; i++) await new Promise((r) => setTimeout(r, 100));
  await refreshEnvelope();
  autoSmooth();
}

function placeThumb() {
  const { size, sm } = padValues();
  const t = $('#pad-thumb');
  t.style.left = `${(size - PAD_SIZES[0]) / (PAD_SIZES[1] - PAD_SIZES[0]) * 100}%`;
  t.style.top = `${100 - sm}%`;
  const sq = $('#pad-square');
  sq.setAttribute('aria-valuenow', size);
  sq.setAttribute('aria-valuetext', `size ${size}%, smoothed ${sm}%`);
}

function drawPad() {
  const sq = $('#pad-square');
  const c = $('#pad-canvas');
  const dpr = window.devicePixelRatio || 1;
  const w = Math.round(sq.clientWidth * dpr);
  const h = Math.round(sq.clientHeight * dpr);
  $('#pad-legend').hidden = !pad.env || $('#look-pad').classList.contains('bare');
  if (!w || !h) return;
  c.width = w;
  c.height = h;
  const ctx = c.getContext('2d');
  const e = pad.env;
  if (!e) return;
  const css = getComputedStyle(document.documentElement);
  const rgb = (name) => {
    const m = css.getPropertyValue(name).trim().match(/^#?([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i);
    return m ? [1, 2, 3].map((k) => parseInt(m[k], 16)) : [60, 60, 60];
  };
  const bands = PAD_BANDS.map(([lo, name]) => [lo, rgb(name)]);
  const img = ctx.createImageData(w, h);
  const span = PAD_SIZES[1] - PAD_SIZES[0];
  for (let y = 0; y < h; y++) {
    const sm = 100 * (1 - (y + 0.5) / h);
    for (let x = 0; x < w; x++) {
      const hz = padHz(PAD_SIZES[0] + span * (x + 0.5) / w, sm);
      const col = (bands.find(([lo]) => hz >= lo) || bands[bands.length - 1])[1];
      const k = 4 * (y * w + x);
      img.data[k] = col[0];
      img.data[k + 1] = col[1];
      img.data[k + 2] = col[2];
      img.data[k + 3] = 255;
    }
  }
  ctx.putImageData(img, 0, 0);
  const xAt = (size) => (size - PAD_SIZES[0]) / span * w;
  // Past where it runs off the field, hatched.
  if (e.clip_from !== null && e.clip_from < PAD_SIZES[1]) {
    const x0 = xAt(Math.max(e.clip_from, PAD_SIZES[0]));
    ctx.save();
    ctx.beginPath();
    ctx.rect(x0, 0, w - x0, h);
    ctx.clip();
    ctx.strokeStyle = 'rgba(2, 4, 3, 0.55)';
    ctx.lineWidth = 2 * dpr;
    for (let d = -h; d < w; d += 7 * dpr) {
      ctx.beginPath();
      ctx.moveTo(d, h);
      ctx.lineTo(d + h, 0);
      ctx.stroke();
    }
    ctx.restore();
  }
  // Natural size, dashed.
  ctx.strokeStyle = 'rgba(223, 232, 227, 0.5)';
  ctx.lineWidth = dpr;
  ctx.setLineDash([3 * dpr, 3 * dpr]);
  ctx.beginPath();
  ctx.moveTo(Math.round(xAt(100)) + 0.5, 0);
  ctx.lineTo(Math.round(xAt(100)) + 0.5, h);
  ctx.stroke();
  ctx.setLineDash([]);
  // The kind's own smoothing: a notch on the left edge.
  const yd = h * (1 - e.default_smoothing / 100);
  const n = 6 * dpr;
  ctx.fillStyle = 'rgba(223, 232, 227, 0.8)';
  ctx.beginPath();
  ctx.moveTo(0, clamp(yd, n, h - n) - n);
  ctx.lineTo(n * 1.2, clamp(yd, n, h - n));
  ctx.lineTo(0, clamp(yd, n, h - n) + n);
  ctx.fill();
}

/** Fetches the envelope when the content or its effects changed (not for size or
 *  smoothing: the chart already covers those). One request at a time. */
async function refreshEnvelope() {
  if ($('#editor').hidden || $('#look-pad').classList.contains('bare')) return;
  const body = contentWithEffects();
  const key = JSON.stringify(body);
  if (key === pad.key) return;
  if (pad.busy) {
    pad.again = true;
    return;
  }
  pad.busy = true;
  $('#pad-square').classList.add('busy');
  try {
    pad.env = await api('POST', '/api/preview/envelope', body);
  } catch (e) {
    pad.env = null; // the preview says what's wrong
  }
  pad.key = key;
  pad.busy = false;
  $('#pad-square').classList.remove('busy');
  const moments = pad.env ? pad.env.moments : 1;
  $('#pad-legend').title = moments > 1 ? `Moving: each spot shows the slowest of ${moments} moments` : '';
  drawPad();
  autoSmooth();
  if (pad.again) {
    pad.again = false;
    refreshEnvelope();
  }
}

/** Groups take a size but no smoothing or chart: the pad is just the Size % box. */
function setPadKind(kind) {
  const bare = kind === 'group';
  $('#look-pad').classList.toggle('bare', bare);
  $('#pad-y').hidden = $('#pad-square').hidden = bare;
  // Fetched afresh for each item opened (its media may have been replaced since).
  pad.env = null;
  pad.key = null;
  drawPad();
  placeThumb();
}

/** Moves the dot (and the boxes) to a size and smoothing in %, snapped to 5 %. */
function setPad(size, sm) {
  const f = $('#editor').elements;
  size = clamp(snap5(size), ...PAD_SIZES);
  sm = clamp(snap5(sm), 0, 100);
  const changed = String(size) !== f.size.value || String(sm) !== f.smoothing.value;
  if (String(sm) !== f.smoothing.value) pad.auto = false;
  f.size.value = size;
  f.smoothing.value = sm;
  placeThumb();
  if (!changed) return;
  f.size.dispatchEvent(new Event('input', { bubbles: true })); // redraws the thumbnail
  const hz = padHz(size, sm);
  if (hz !== undefined) {
    const out = $('#editor-hz');
    out.textContent = `≈ ${Math.round(hz)} Hz at ${size}% · smoothed ${sm}%`;
    out.style.color = hz < 30 ? 'var(--warn)' : '';
  }
}

function wirePad() {
  const sq = $('#pad-square');
  const fromPointer = (ev) => {
    const r = sq.getBoundingClientRect();
    const fx = clamp((ev.clientX - r.left) / r.width, 0, 1);
    const fy = clamp((ev.clientY - r.top) / r.height, 0, 1);
    setPad(PAD_SIZES[0] + fx * (PAD_SIZES[1] - PAD_SIZES[0]), 100 * (1 - fy));
  };
  sq.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    sq.setPointerCapture(ev.pointerId);
    sq.focus({ preventScroll: true });
    fromPointer(ev);
    ev.preventDefault();
  });
  sq.addEventListener('pointermove', (ev) => {
    if (sq.hasPointerCapture(ev.pointerId)) fromPointer(ev);
  });
  sq.addEventListener('keydown', (ev) => {
    const step = { ArrowLeft: [-5, 0], ArrowRight: [5, 0], ArrowUp: [0, 5], ArrowDown: [0, -5] }[ev.key];
    if (!step) return;
    ev.preventDefault();
    const { size, sm } = padValues();
    setPad(size + step[0], sm + step[1]);
  });
  // Typing in a box moves the dot.
  const f = $('#editor').elements;
  f.size.addEventListener('input', () => { placeThumb(); autoSmooth(); });
  f.smoothing.addEventListener('input', () => { pad.auto = false; placeThumb(); });
  // Drawn at the square's own resolution, whenever it appears or changes size.
  new ResizeObserver(() => drawPad()).observe(sq);
}

function setKind(kind, content) {
  $('#kind-fields').replaceChildren(...kindFields(kind, content), ...fontField(kind, content));
  updatePreview();
}

function openEditor(item, group) {
  editing = item || null;
  editingGroup = group || null;
  const f = $('#editor');
  // Edit in place: in the playlist tab, or inside the group's card.
  const home = editingGroup ? $(`#groups [data-group="${CSS.escape(editingGroup)}"]`) : $('#tab-playlist');
  if (editingGroup && home.classList.contains('collapsed')) setCollapsed(home, false);
  home.append(f);
  // Groups can't contain groups.
  const groupOpt = $('option[value="group"]', f);
  groupOpt.hidden = groupOpt.disabled = !!editingGroup;
  const c = item ? item.content : { kind: 'text' };
  const g = editingGroup && state.show.groups.find((x) => x.id === editingGroup);
  $('#editor-title').textContent = (item ? 'Edit item' : 'New item') + (g ? ` in ${g.name}` : '');
  f.kind.value = c.kind;
  f.seconds.value = item ? item.seconds : DEFAULT_SECONDS[c.kind];
  f.elements.size.value = Math.round((item && item.scale !== undefined ? item.scale : 1) * 100);
  const smoothing = item && item.smoothing !== undefined && item.smoothing !== null ? Math.round(item.smoothing * 100) : defaultSmoothing(c);
  f.elements.smoothing.value = smoothing;
  pad.auto = !item;
  pad.anim = c.name;
  setEffects(item && item.effects);
  f.enabled.checked = item ? item.enabled : true;
  $('#fx').hidden = c.kind === 'group';
  f.hidden = false;
  setPadKind(c.kind);
  setKind(c.kind, c);
  $('#add-item').hidden = true;
  f.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
}

function closeEditor() {
  const f = $('#editor');
  f.hidden = true;
  $('#tab-playlist').append(f);
  $('#add-item').hidden = false;
  editing = null;
  editingGroup = null;
}

// ---------- take ----------

function chip(label, onclick, cls) {
  return h('button', { class: cls || '', onclick }, label);
}

function renderTake() {
  $('#animation-chips').replaceChildren(...state.animations.map((a) =>
    h('button', { title: ANIMATION_NOTES[a] || '', onclick: () => takeContent({ kind: 'animation', name: a }) }, a)));
  $('#pattern-chips').replaceChildren(...state.patterns.map((p) =>
    chip(p === 'ilda' ? 'ILDA test' : p, () => takeContent({ kind: 'pattern', name: p }), p === 'ilda' ? 'accent' : '')));
  const chips = [];
  ilds().forEach((m) => chips.push(chip('▶ ' + m, () => takeContent({ kind: 'ilda', file: m }))));
  svgs().forEach((m) => {
    chips.push(chip('✎ ' + m, () => takeContent({ kind: 'svg', file: m })));
    chips.push(chip('✍ trace ' + m, () => takeContent({ kind: 'trace', file: m, seconds: 8 })));
    chips.push(chip('📡 pings on ' + m, () => takeContent({ kind: 'pings', file: m })));
  });
  state.show.events.forEach((e) => chips.push(chip('⏱ ' + e.name, () => takeContent({ kind: 'countdown', event: e.id, after_text: 'COMPLETE' }))));
  state.show.boards.forEach((b) => {
    chips.push(chip('🏆 top 3 ' + b.title, () => takeContent({ kind: 'leaders', board: b.id, top: 3 })));
    chips.push(chip('📋 ' + b.title, () => takeContent({ kind: 'leaderboard', board: b.id, per_page: 1, page_seconds: 3, per_visit: 5, style: 'auto' })));
  });
  $('#content-chips').replaceChildren(...(chips.length ? chips : [h('span', { class: 'hint' }, 'Nothing yet.')]));
}

// ---------- events ----------

function renderEvents() {
  const box = $('#events');
  box.replaceChildren();
  state.show.events.forEach((e) => {
    const form = h('form', { class: 'card' },
      h('label', {}, 'Name', h('input', { name: 'name', value: e.name, required: true })),
      h('div', { class: 'row' }, ...utcFields('start', 'Starts', e.start)),
      h('div', { class: 'row' }, ...utcFields('end', 'Ends', e.end)),
      beaconFields(e.beacon),
      h('div', { class: 'row' },
        h('button', { class: 'accent' }, 'Save'),
        h('button', { type: 'button', onclick: () => takeContent({ kind: 'countdown', event: e.id, after_text: 'COMPLETE' }) }, 'Take clock'),
        h('button', {
          type: 'button',
          onclick: () => { if (confirm(`Delete ${e.name}?`)) act(() => api('DELETE', `/api/events/${encodeURIComponent(e.id)}`)); },
        }, 'Delete')));
    form.addEventListener('submit', (ev) => {
      ev.preventDefault();
      act(() => api('PUT', `/api/events/${encodeURIComponent(e.id)}`,
        { name: form.elements.name.value, start: utcValue(form, 'start'), end: utcValue(form, 'end'), beacon: beaconValue(form) }), 'Saved');
    });
    box.append(form);
  });
}

/** An event's beacon: Morse on a spare colour channel while it's on, or always. */
function beaconFields(beacon) {
  const free = state.signal_channels || [];
  if (!beacon && !free.length) {
    return h('p', { class: 'hint' }, 'No beacon: this output has no spare color channel to send one on.');
  }
  const b = beacon || { channel: free[0], text: '', wpm: 6, pause_seconds: 5, when: 'during' };
  // One set up for another laser keeps its channel in the list, so saving doesn't move it.
  const channels = free.includes(b.channel) ? free : [b.channel, ...free];
  const text = h('input', { name: 'beacon_text', value: b.text, placeholder: 'MOE', maxlength: '100' });
  const fields = h('div', { class: 'row' },
    h('label', {}, 'Sends on', h('select', { name: 'beacon_channel' },
      ...channels.map((c) => h('option', { value: c, selected: c === b.channel }, channelLabel(c) + (free.includes(c) ? '' : ', not free here'))))),
    h('label', {}, 'Message', text),
    h('label', {}, 'WPM (5 to 8 reads well)', h('input', { name: 'beacon_wpm', type: 'number', min: 1, max: 100, step: 'any', value: b.wpm })),
    h('label', {}, 'Pause between repeats (s)', h('input', { name: 'beacon_pause', type: 'number', min: 0, max: 3600, step: 'any', value: b.pause_seconds })),
    h('label', {}, 'When', h('select', { name: 'beacon_when' },
      h('option', { value: 'during', selected: b.when !== 'always' }, 'Only during this event'),
      h('option', { value: 'always', selected: b.when === 'always' }, 'Always'))));
  const on = h('input', { type: 'checkbox', name: 'beacon_on', checked: !!beacon });
  const show = () => { fields.hidden = !on.checked; text.required = on.checked; };
  on.addEventListener('change', show);
  show();
  return h('fieldset', { class: 'fx beacon-fields' },
    h('legend', {}, 'Beacon'),
    h('label', { class: 'chk' }, on, 'Send Morse on a spare channel'), fields,
    h('p', { class: 'hint' }, 'For an infrared emitter, seen only by a camera. It sends whatever is playing. Stop (blackout) turns it off with everything else until the show resumes. The dot at the top of the page shows the code being sent, not whether the emitter is lit.'));
}

/** The form's beacon as the API takes it: null = none, undefined (left as it was) if there's nowhere to send one. */
function beaconValue(form) {
  const f = form.elements;
  if (!f.beacon_on) return undefined;
  if (!f.beacon_on.checked) return null;
  return { channel: f.beacon_channel.value, text: f.beacon_text.value, wpm: Number(f.beacon_wpm.value), pause_seconds: Number(f.beacon_pause.value), when: f.beacon_when.value };
}

// ---------- boards ----------

function ranked(board) {
  const sorted = board.entries.slice().sort((a, b) => (board.ascending ? a.score - b.score : b.score - a.score));
  let rank = 0;
  return sorted.map((e, i) => {
    if (i === 0 || e.score !== sorted[i - 1].score) rank = i + 1;
    return [rank, e];
  });
}

function renderBoards() {
  const box = $('#boards');
  box.replaceChildren();
  state.show.boards.forEach((b) => {
    const path = `/api/boards/${encodeURIComponent(b.id)}`;
    const entry = (body) => act(() => api('POST', path + '/entries', body));
    const settings = h('form', { class: 'row' },
      h('label', {}, 'Title', h('input', { name: 'title', value: b.title, required: true })),
      h('label', {}, 'Unit', h('input', { name: 'unit', value: b.unit })),
      h('label', { class: 'chk' }, h('input', { name: 'ascending', type: 'checkbox', checked: b.ascending }), 'Lowest wins'),
      h('button', {}, 'Save'));
    settings.addEventListener('submit', (ev) => {
      ev.preventDefault();
      act(() => api('PUT', path, Object.assign({}, b, {
        title: settings.elements.title.value, unit: settings.unit.value, ascending: settings.ascending.checked,
      })), 'Saved');
    });

    const rows = ranked(b).map(([rank, e]) => {
      const score = h('input', { type: 'number', min: 0, max: 9999, step: 1, value: e.score });
      score.addEventListener('change', () => entry({ name: e.name, score: Number(score.value) }));
      return h('tr', {},
        h('td', { class: 'rank' }, rank + '.'),
        h('td', {}, e.name),
        h('td', { class: 'score' }, score),
        h('td', { class: 'btns' },
          h('button', { class: 'small', onclick: () => entry({ name: e.name, add: -1 }) }, '−1'),
          ' ',
          h('button', { class: 'small', onclick: () => entry({ name: e.name, add: 1 }) }, '+1'),
          ' ',
          h('button', {
            class: 'small',
            onclick: () => { if (confirm(`Remove ${e.name}?`)) act(() => api('DELETE', `${path}/entries/${encodeURIComponent(e.name)}`)); },
          }, '✕')));
    });

    const add = h('form', { class: 'row' },
      h('label', {}, 'Team / call', h('input', { name: 'name', required: true, placeholder: 'TEAM A' })),
      h('label', {}, 'Points', h('input', { name: 'score', type: 'number', min: 0, max: 9999, step: 1, value: 0 })),
      h('button', { class: 'accent' }, 'Add'));
    add.addEventListener('submit', (ev) => {
      ev.preventDefault();
      entry({ name: add.elements.name.value, score: Number(add.score.value) });
    });

    box.append(h('div', { class: 'card' },
      h('div', { class: 'row' },
        h('h3', { style: 'flex:1' }, b.title),
        h('button', { onclick: () => takeContent({ kind: 'leaders', board: b.id, top: 3 }) }, 'Take leaders'),
        h('button', { onclick: () => takeContent({ kind: 'leaderboard', board: b.id, per_page: 1, page_seconds: 3, per_visit: 5, style: 'auto' }) }, 'Take everyone'),
        h('button', { onclick: () => openFeed(b) }, 'Live scores…'),
        h('button', { onclick: () => { if (confirm(`Delete board ${b.title}?`)) act(() => api('DELETE', path)); } }, 'Delete')),
      settings,
      b.feed ? h('p', { class: 'feed-live', 'data-board': b.id }, b.feed.on ? 'Live scores: waiting…' : 'Live scores are paused.') : null,
      h('table', {}, h('thead', {}, h('tr', {}, h('th', {}, '#'), h('th', {}, 'Name'), h('th', {}, 'Score'), h('th', {}))),
        h('tbody', {}, rows.length ? rows : h('tr', {}, h('td', { colspan: 4, class: 'hint' }, 'No scores yet.')))),
      add,
      h('small', {}, `API: POST ${path}/entries {"name": "...", "score": 5} or {"name": "...", "add": 1}`)));
  });
  feedLive(state.now && state.now.feeds);
}

// ---------- live boards ----------

/** Each live board's state, under its title. */
function feedLive(feeds) {
  $$('.feed-live').forEach((el) => {
    const s = (feeds || {})[el.dataset.board];
    if (!s) return;
    const ago = s.ok_secs === null ? '' : s.ok_secs < 90 ? `${s.ok_secs} s ago` : `${Math.round(s.ok_secs / 60)} min ago`;
    el.classList.toggle('bad', !!s.error);
    el.textContent = s.error ? `Live scores failing: ${s.error}. The board keeps its last scores${ago ? ` (last answer ${ago})` : ''}.`
      : ago ? `Live scores: ${s.teams} teams, checked ${ago}. Scores changed here by hand are replaced at the next check.${s.notes.length ? ` Left out: ${s.notes.join('; ')}.` : ''}`
        : 'Live scores: waiting for the first answer…';
  });
}

/** Sets up a board's live scores: fetch, pick the list, the team and the points, see the result. */
function openFeed(board) {
  const form = $('#feed');
  const was = board.feed || { on: true, url: '', headers: [], every_seconds: 60, divide: 1, sum: false };
  // What's picked; null until an answer has been read.
  let picked = board.feed ? { rows: was.rows, name: was.name, score: was.score } : null;
  let tables = [];
  let turn = 0;
  const url = h('input', { name: 'url', type: 'url', required: true, value: was.url, placeholder: 'https://scores.example.org/api/scoreboard' });
  const headers = h('textarea', { name: 'headers', rows: 2, placeholder: 'Authorization: Token …' }, was.headers.join('\n'));
  const every = h('input', { type: 'number', min: 15, max: 86400, step: 1, value: was.every_seconds });
  const divide = h('input', { type: 'number', min: 0.001, step: 'any', value: was.divide });
  const sum = h('input', { type: 'checkbox', checked: was.sum });
  const on = h('input', { type: 'checkbox', checked: was.on });
  const fetchBtn = h('button', { type: 'button', class: 'accent' }, 'Fetch');
  const mapping = h('div');
  const result = h('div', { 'aria-live': 'polite' });
  const save = h('button', { class: 'accent', disabled: true }, 'Use these scores');

  const feed = () => Object.assign({
    on: on.checked, url: url.value.trim(), headers: headers.value.split('\n').map((x) => x.trim()).filter(Boolean),
    every_seconds: Number(every.value) || 60, divide: Number(divide.value), sum: sum.checked,
  }, picked || { rows: '', name: '', score: '' });

  /** Asks the show what this feed would put on the board. `again` asks the API again. */
  async function preview(again) {
    const mine = ++turn;
    save.disabled = true;
    fetchBtn.disabled = !!again;
    if (again) result.replaceChildren(h('small', {}, 'fetching…'));
    try {
      const r = await api('POST', '/api/feed/preview', { feed: feed(), ascending: board.ascending, fetch: !!again, guess: !picked });
      if (mine !== turn) return;
      tables = r.tables;
      if (!picked && tables.length) picked = { rows: r.feed.rows, name: r.feed.name, score: r.feed.score };
      showMapping();
      showResult(r);
    } catch (e) {
      if (mine === turn) result.replaceChildren(h('p', { class: 'feed-bad' }, e.message));
    } finally {
      if (mine === turn) fetchBtn.disabled = false;
    }
  }

  function showMapping() {
    if (!picked) { mapping.replaceChildren(); return; }
    const t = tables.find((x) => x.path === picked.rows);
    const columns = t ? t.columns : [];
    const choose = (label, options, now, set) => {
      const sel = h('select', {}, options.some(([v]) => v === now) ? null : h('option', { value: now }, `${now || '(choose)'} (not in this answer)`),
        options.map(([v, text]) => h('option', { value: v }, text)));
      sel.value = now;
      sel.onchange = () => { set(sel.value); preview(); };
      return h('label', {}, label, sel);
    };
    const column = (c) => {
      const what = c.path === '@key' ? 'its label' : c.path || 'the value itself';
      const eg = c.samples.join(', ');
      return [c.path, `${what}: ${eg.length > 50 ? eg.slice(0, 50) + '…' : eg || 'empty'}`];
    };
    mapping.replaceChildren(
      choose('The list of teams', tables.map((x) => [x.path, `${x.path || 'the whole answer'} (${x.count} rows)`]), picked.rows, (v) => {
        const to = tables.find((x) => x.path === v);
        picked = { rows: v, name: (to && to.name) || '', score: (to && to.score) || '' };
      }),
      h('div', { class: 'row' },
        choose('Team name', columns.map(column), picked.name, (v) => { picked.name = v; }),
        choose('Points', columns.filter((c) => c.numeric).map(column), picked.score, (v) => { picked.score = v; })));
  }

  function showResult(r) {
    const entries = ranked({ entries: r.entries, ascending: board.ascending });
    save.disabled = !entries.length;
    result.replaceChildren(
      r.error ? h('p', { class: 'feed-bad' }, r.error) : h('p', {}, `${board.title} would read (${entries.length} teams):`),
      entries.length ? h('table', {}, h('tbody', {}, entries.slice(0, 10).map(([rank, e]) => h('tr', {},
        h('td', { class: 'rank' }, rank + '.'), h('td', {}, e.name), h('td', { class: 'score' }, `${e.score}${board.unit}`))))) : '',
      entries.length > 10 ? h('small', {}, `and ${entries.length - 10} more`) : '',
      r.notes.length ? h('ul', {}, r.notes.map((n) => h('li', {}, n))) : '');
  }

  const close = () => { turn++; form.hidden = true; form.replaceChildren(); };
  fetchBtn.onclick = () => { if (url.reportValidity()) preview(true); };
  // A different API has different lists: guess afresh.
  url.onchange = () => { picked = null; tables = []; save.disabled = true; mapping.replaceChildren(); result.replaceChildren(); };
  divide.onchange = sum.onchange = () => { if (picked) preview(); };
  // Enter in a field fetches until there's something to save.
  form.onsubmit = (ev) => {
    ev.preventDefault();
    if (save.disabled) { fetchBtn.click(); return; }
    act(async () => { await api('PUT', `/api/boards/${encodeURIComponent(board.id)}/feed`, feed()); close(); }, 'Live scores saved');
  };
  form.replaceChildren(
    h('h3', {}, `Live scores for ${board.title}`),
    h('p', { class: 'hint' }, 'Paste the address of any scoreboard API that answers JSON and press Fetch. The likeliest list, team and points are picked for you: check them against the board below.'),
    h('label', {}, 'URL', url),
    h('label', {}, 'Headers, one a line (an API key, say)', headers),
    h('div', { class: 'row' }, fetchBtn),
    mapping,
    h('div', { class: 'row' },
      h('label', {}, 'Check every (seconds)', every),
      h('label', {}, 'Divide points by', divide, h('small', {}, 'boards go up to 9999, whole points'))),
    h('label', { class: 'chk' }, sum, 'Add up rows with the same team (for a log of finds)'),
    h('label', { class: 'chk' }, on, 'Keep the board up to date'),
    result,
    h('div', { class: 'row' }, save, h('button', { type: 'button', onclick: close }, 'Cancel'),
      board.feed ? h('button', {
        type: 'button',
        onclick: () => { if (confirm(`Stop live scores for ${board.title}? Its scores stay as they are.`)) act(async () => { await api('PUT', `/api/boards/${encodeURIComponent(board.id)}/feed`, null); close(); }, 'Back to scores by hand'); },
      }, 'Remove live scores') : null));
  form.hidden = false;
  form.scrollIntoView({ block: 'start' });
  if (board.feed) preview(); else url.focus();
}

// ---------- media ----------

/** Shows server SVG as an image: browsers never run scripts or load anything from an <img>. */
function showSvg(box, blob) {
  const url = URL.createObjectURL(blob);
  const img = h('img', { src: url, alt: '' });
  img.onload = () => URL.revokeObjectURL(url);
  box.replaceChildren(img);
}

async function svgPreview(box, content) {
  try {
    const res = await api('POST', '/api/preview', content);
    showSvg(box, await res.blob());
  } catch (e) {
    box.textContent = e.message;
  }
}

function renderMedia() {
  const box = $('#media');
  box.replaceChildren();
  state.media.forEach((name) => {
    const content = mediaContent(name);
    const prev = h('div', { class: 'preview' });
    svgPreview(prev, content);
    box.append(h('div', { class: 'card' },
      prev,
      h('b', { title: name }, name),
      h('div', { class: 'row' },
        h('button', { class: 'small', onclick: () => takeContent(content) }, 'Take'),
        h('button', { class: 'small', onclick: () => act(() => api('POST', '/api/items', { seconds: content.kind === 'ilda' ? 0 : 10, content }), 'Added to playlist') }, '+ Playlist'),
        h('button', {
          class: 'small',
          onclick: () => { if (confirm(`Delete ${name}?`)) act(() => api('DELETE', `/api/media/${encodeURIComponent(name)}`)); },
        }, '✕'))));
  });
}

// ---------- network ----------

const NET_KINDS = { wifi: 'Wi-Fi', wired: 'Wired', loopback: 'Loopback', other: 'Virtual' };

/** Seconds as "45 s", "12 m", "2 h 05 m": lease and session ages, not exact timing. */
function netAge(secs) {
  if (secs < 60) return `${Math.round(secs)} s`;
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins} m`;
  return `${Math.floor(mins / 60)} h ${String(mins % 60).padStart(2, '0')} m`;
}

function netRow(label, value) {
  return [h('span', {}, label), h('b', {}, value)];
}

/** One interface: what it is, what it's on, and how it got there. */
function netInterface(i) {
  const rows = netRow('Address', i.addrs.length ? i.addrs.join(', ') : 'none');
  if (i.mac) rows.push(...netRow('MAC', i.mac));
  if (i.ssid) rows.push(...netRow('Wi-Fi network', i.ssid));
  else if (i.kind === 'wifi') rows.push(...netRow('Wi-Fi network', 'not joined to one'));
  if (i.gateway) rows.push(...netRow('Gateway', i.gateway));
  if (i.dhcp) {
    const d = i.dhcp;
    const bits = [
      d.server && `from ${d.server}`,
      d.lease_seconds && `${netAge(d.lease_seconds)} lease`,
      d.expires && `until ${d.expires}`,
    ].filter(Boolean);
    rows.push(...netRow('DHCP', bits.length ? bits.join(', ') : 'yes'));
  } else if (i.method === 'DHCP') {
    rows.push(...netRow('DHCP', 'yes (NetworkManager shows no lease details)'));
  } else if (i.method === 'static' && i.addrs.length) {
    rows.push(...netRow('DHCP', 'no: this address is set by hand in its profile'));
  } else if (i.method === 'shared') {
    rows.push(...netRow('DHCP', 'no: this port hands out addresses itself'));
  }
  return h('div', { class: 'net-if' },
    h('div', { class: 'net-name' },
      h('b', {}, i.name),
      h('span', { class: 'tag' }, NET_KINDS[i.kind] || i.kind),
      h('span', { class: i.up ? 'tag up' : 'tag' }, i.up ? 'up' : 'down')),
    h('div', { class: 'net-rows' }, rows));
}

async function renderNetwork() {
  const box = $('#network-body');
  let net;
  try {
    net = await api('GET', '/api/network');
  } catch (e) {
    box.replaceChildren(h('p', { class: 'hint' }, `Can't read the network: ${e.message}`));
    return;
  }
  const host = [];
  if (net.hostname) host.push(...netRow('Host name', net.hostname));
  if (net.dns.length) host.push(...netRow('DNS', net.dns.join(', ')));
  const sessions = net.sessions.map((c) => h('div', { class: 'net-session' }, h('b', {}, c.ip), h('span', {}, `on for ${netAge(c.seconds)}`)));
  const parts = [
    ...net.interfaces.map(netInterface),
    host.length ? h('div', { class: 'net-rows net-host' }, host) : null,
    h('div', { class: 'net-panel' },
      h('h3', {}, `Control panel: ${net.sessions.length} ${net.sessions.length === 1 ? 'session' : 'sessions'}`),
      h('p', { class: 'hint' }, 'Browsers with this page open, including the one you are reading. A tab that closes drops off within a few seconds.'),
      ...sessions),
    net.manager ? null : h('p', { class: 'hint' }, 'No NetworkManager on this host, so there is no DHCP lease to read; the rest comes from the kernel.'),
  ];
  box.replaceChildren(...parts.filter(Boolean));
  renderEthernet(net.ethernet);
}

/** The Ethernet port's mode, or a note that it isn't set up for switching. */
function renderEthernet(mode) {
  const busy = $('#ethernet').dataset.busy === '1';
  $$('#ethernet input[name=eth]').forEach((r) => {
    r.disabled = !mode || busy;
    if (!busy) r.checked = r.value === mode;
  });
  $('#eth-note').textContent = !mode
    ? 'Not set up on this host: run scripts/network-setup.sh on the Pi once (pi-helios-setup.sh does).'
    : mode === 'share'
      ? 'Sharing: the Pi is 10.42.0.1 on this port. Switch to Join before plugging it into a venue\'s network, or it will hand out addresses there too.'
      : 'Joining: it takes an address from the network it\'s plugged into. Switch back to Share for a laptop plugged straight in.';
}

function wireNetwork() {
  $$('#ethernet input[name=eth]').forEach((r) => {
    r.addEventListener('change', () => {
      const box = $('#ethernet');
      box.dataset.busy = '1';
      act(async () => {
        try {
          await api('PUT', '/api/network/ethernet', { mode: r.value });
        } finally {
          box.dataset.busy = '';
          renderNetwork();
        }
      }, r.value === 'share' ? 'Ethernet: sharing' : 'Ethernet: joining');
    });
  });
  const form = $('#wifi-join');
  $('#wifi-scan').onclick = () => act(async () => {
    $('#wifi-scan').textContent = 'Looking…';
    try {
      const nets = await api('GET', '/api/network/wifi');
      form.ssid.replaceChildren(...nets.map((n) => h('option', { value: n.ssid },
        `${n.ssid} (${n.signal}%${n.security ? '' : ', open'})${n.in_use ? ' · on it now' : ''}`)));
      form.hidden = !nets.length;
      if (!nets.length) toast('No networks in range');
    } finally {
      $('#wifi-scan').textContent = 'Find networks';
    }
  });
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const ssid = form.ssid.value;
    act(async () => {
      const joined = await api('POST', '/api/network/wifi', { ssid, password: form.password.value });
      form.password.value = '';
      toast(`Joined ${ssid}${joined && joined.address ? ` at ${joined.address}` : ''}`, true);
    });
  });
}

// ---------- signal channels ----------

const SIGNAL_MODES = [['off', 'Off'], ['on', 'Steady'], ['pwm', 'PWM'], ['morse', 'Morse'], ['data', 'Serial data']];
/** The settings last drawn, so a refresh doesn't wipe what's being typed. */
let signalsShown = null;

/** One channel's controls, for the signal it has now (or off). */
function signalRow(name, sig, called) {
  const s = sig || { mode: 'off' };
  const pct = (v) => Math.round((v === undefined ? 1 : v) * 100);
  const field = (label, input, note) => h('label', {}, label, input, note ? h('small', {}, note) : null);
  const num = (n, value, attrs) => h('input', Object.assign({ name: n, type: 'number', value }, attrs));
  const fields = {
    on: [field('Level %', num('level', pct(s.level), { min: 0, max: 100, step: 1 }))],
    pwm: [field('Frequency (Hz)', num('hz', s.hz || 1000, { min: 0.1, step: 0.1 })),
      field('Duty %', num('duty', pct(s.duty === undefined ? 0.5 : s.duty), { min: 0, max: 100, step: 1 })),
      field('Level %', num('level', pct(s.level), { min: 0, max: 100, step: 1 }))],
    morse: [field('Text', h('input', { name: 'text', value: s.text || 'CQ CQ DE K0HRV' })),
      field('WPM', num('wpm', s.wpm || 20, { min: 1, max: 100, step: 1 })),
      field('Level %', num('level', pct(s.level), { min: 0, max: 100, step: 1 }))],
    data: [field('Message', h('input', { name: 'text', value: s.text || 'K0HRV' })),
      field('Baud', num('baud', s.baud || 1200, { min: 1, step: 1 }), 'up to half the scan rate'),
      field('Gap between repeats (ms)', num('gap_ms', s.gap_ms === undefined ? 100 : s.gap_ms, { min: 0, step: 10 })),
      field('Level %', num('level', pct(s.level), { min: 0, max: 100, step: 1 })),
      h('label', { class: 'chk' }, h('input', { type: 'checkbox', name: 'invert', checked: !!s.invert }), 'Invert (idle off)')],
  };
  const box = h('div', { class: 'row signal-fields' });
  const mode = h('select', { name: 'mode' }, ...SIGNAL_MODES.map(([v, l]) => h('option', { value: v, selected: v === s.mode }, l)));
  const show = () => box.replaceChildren(...(fields[mode.value] || []));
  mode.addEventListener('change', show);
  show();
  return h('fieldset', { class: 'fx signal', 'data-channel': name },
    h('legend', {}, name[0].toUpperCase() + name.slice(1)),
    h('label', {}, 'Sends', mode),
    h('label', {}, 'Name', h('input', { name: 'called', value: called || '', placeholder: `IR fox on ${name}`, maxlength: '40' })), box);
}

/** A channel's controls as the API takes them; null = off. */
function signalValue(fs) {
  const v = (n) => { const el = fs.querySelector(`[name=${n}]`); return el ? el.value : undefined; };
  const n = (k) => Number(v(k));
  const level = n('level') / 100;
  switch (v('mode')) {
    case 'on': return { mode: 'on', level };
    case 'pwm': return { mode: 'pwm', hz: n('hz'), duty: n('duty') / 100, level };
    case 'morse': return { mode: 'morse', text: v('text'), wpm: n('wpm'), level };
    case 'data': return { mode: 'data', text: v('text'), baud: n('baud'), gap_ms: n('gap_ms'), invert: fs.querySelector('[name=invert]').checked, level };
    default: return null;
  }
}

function renderSignals() {
  const card = $('#signals');
  if (!state.show) return;
  const free = state.signal_channels || [];
  const current = (state.show.settings && state.show.settings.signals) || {};
  const names = (state.show.settings && state.show.settings.signal_names) || {};
  const key = JSON.stringify([free, current, names]);
  if (key === signalsShown || card.contains(document.activeElement)) return;
  signalsShown = key;
  $('#signals-apply').hidden = !free.length;
  $('#signal-rows').replaceChildren(...(free.length
    ? free.map((c) => signalRow(c, current[c], names[c]))
    : [h('p', { class: 'hint' }, 'None free: only the Helios has spare colour channels, and only those not listed in [helios] channels.')]));
}

function wireSignals() {
  $('#signals').addEventListener('submit', (e) => {
    e.preventDefault();
    const body = {}, names = {};
    $$('#signal-rows fieldset.signal').forEach((fs) => {
      const s = signalValue(fs);
      if (s) body[fs.dataset.channel] = s;
      names[fs.dataset.channel] = fs.querySelector('[name=called]').value;
    });
    act(async () => {
      await api('PUT', '/api/signals', { ...body, names });
      signalsShown = null;
    }, Object.keys(body).length ? 'Saved, signals on' : 'Saved, signals off');
  });
}

/** Whether the panel asks for a password, and where it was set. */
function renderPassword(pw) {
  if (!pw) return;
  const st = $('#pw-state');
  st.textContent = pw.set
    ? (pw.source === 'config' ? 'Set in the config file ([web] password). Setting one here takes over from it.' : 'Set. The panel and API ask for it.')
    : 'None: anyone on the network can drive the laser. Set one before the event.';
  st.className = pw.set ? '' : 'warn';
  $('#pw-off').hidden = !pw.set;
}

function wirePassword() {
  const f = $('#password-form');
  const set = (password, msg) => act(async () => {
    await api('PUT', '/api/password', { password });
    f.reset();
    // The browser asks for the new password on its next request: reload into that now.
    setTimeout(() => location.reload(), 900);
  }, msg);
  f.addEventListener('submit', (e) => {
    e.preventDefault();
    const pw = f.password.value;
    if (pw.length < 6) return toast('A password needs 6 characters or more');
    if (pw !== f.again.value) return toast("The two don't match");
    set(pw, 'Password set');
  });
  $('#pw-off').onclick = () => {
    if (confirm('Turn the password off? Anyone on the network could then drive the laser.')) set('', 'Password off');
  };
}

let netTimer = null;

/** Polls while the Setup tab is on screen, and not at all while it isn't. */
function netPoll(on) {
  clearInterval(netTimer);
  netTimer = null;
  if (!on) return;
  renderNetwork();
  netTimer = setInterval(renderNetwork, 5000);
}

// ---------- backup ----------

function restoreParts() {
  const parts = {};
  $$('#restore-parts input').forEach((c) => { parts[c.name] = c.checked; });
  return parts;
}

function partsSummary(parts) {
  const names = { playlist: 'playlist & groups', events: 'events', boards: 'boards & scores', settings: 'settings' };
  return Object.keys(names).filter((k) => parts[k]).map((k) => names[k]).join(', ');
}

async function renderSnapshots() {
  const box = $('#snapshots');
  let snaps = [];
  try { snaps = await api('GET', '/api/snapshots'); } catch (e) { box.textContent = e.message; return; }
  box.replaceChildren(h('p', { class: 'hint' }, snaps.length ? 'Or from a snapshot on the laser:' : 'No snapshots on the laser yet.'),
    ...snaps.map((snap) => h('div', { class: 'snapshot' },
      h('b', { title: snap.name }, snap.name),
      h('small', {}, snap.saved ? snap.saved.replace('T', ' ').replace('Z', ' UTC') : ''),
      h('button', {
        class: 'small accent',
        onclick: () => {
          const parts = restoreParts();
          if (!confirm(`Restore ${partsSummary(parts)} from ${snap.name}?`)) return;
          act(async () => {
            const safety = await api('POST', `/api/snapshots/${encodeURIComponent(snap.name)}/restore`, parts);
            toast(`Restored. The previous show is saved as ${safety}.`, true);
            renderSnapshots();
          });
        },
      }, 'Restore'),
      h('a', { class: 'button', href: `/api/snapshots/${encodeURIComponent(snap.name)}`, download: '' }, 'Download'),
      h('button', {
        class: 'small',
        onclick: () => { if (confirm(`Delete snapshot ${snap.name}?`)) act(async () => { await api('DELETE', `/api/snapshots/${encodeURIComponent(snap.name)}`); renderSnapshots(); }); },
      }, '✕'))));
}

function wireBackup() {
  const save = $('#snap-save');
  save.addEventListener('submit', (e) => {
    e.preventDefault();
    act(async () => {
      const name = await api('POST', '/api/snapshots', { name: save.elements.name.value });
      save.reset();
      toast(`Saved snapshot ${name}`, true);
      renderSnapshots();
    });
  });
  const file = $('#restore-file');
  file.addEventListener('change', () => {
    const f = file.files[0];
    if (!f) return;
    const parts = restoreParts();
    if (!confirm(`Restore ${partsSummary(parts)} from ${f.name}?`)) { file.value = ''; return; }
    act(async () => {
      let bundle;
      try { bundle = JSON.parse(await f.text()); } catch (e) { throw new Error(`${f.name} isn't a backup file`); }
      const safety = await api('POST', '/api/restore', { bundle, parts });
      file.value = '';
      toast(`Restored. The previous show is saved as ${safety}.`, true);
      renderSnapshots();
    });
  });
  $$('.tabs button').forEach((b) => b.addEventListener('click', () => { if (b.dataset.tab === 'setup') renderSnapshots(); }));
}

// ---------- setup ----------

function renderCal(cal) {
  if (!cal) return;
  const f = $('#cal');
  if (!f.contains(document.activeElement)) {
    ['scale_x', 'scale_y', 'offset_x', 'offset_y'].forEach((k) => { f.elements[k].value = cal[k]; });
  }
  $$('#geometry .slider').forEach((s) => {
    const input = $('input', s);
    if (document.activeElement !== input && !s.dragging) {
      input.value = cal[s.dataset.which];
      showSlider(s);
    }
  });
  const rot = $('#rotate');
  if (document.activeElement !== $('input', rot) && !rot.dragging) {
    $('input', rot).value = cal.rotate_deg || 0;
    showRotation();
  }
  $$('#zone .slider').forEach((s) => {
    const input = $('input', s);
    if (document.activeElement !== input && !s.dragging) {
      input.value = Math.round((cal[s.dataset.edge] ?? (s.dataset.edge.endsWith('left') || s.dataset.edge.endsWith('bottom') ? -1 : 1)) * 100);
      showEdge(s);
    }
  });
  $('#cal-toml').textContent = '[calibration]\n' + Object.entries(cal).map(([k, v]) => `${k} = ${v}`).join('\n');
  const np = state.now || {};
  const st = $('#cal-state');
  st.textContent = np.calibration_saved ? 'Calibration saved' : '● Unsaved changes';
  st.className = np.calibration_saved ? 'clean' : 'dirty';
  const output = np.output === 'audio' ? 'headphone jack' : np.output === 'helios' ? 'Helios DAC' : np.output;
  $('#cal-source').textContent = (np.calibration_source === 'show'
    ? 'A restart loads the calibration saved with the show'
    : 'A restart loads [calibration] from the config file') + ` for the ${output} output.`;
  $('#cal-revert').disabled = np.calibration_saved;
  $('#cal-forget').hidden = np.calibration_source !== 'show';
}

function showRotation() {
  const v = Number($('#rotate input').value);
  $('#rotate b').textContent = (v > 0 ? '+' : '') + v.toFixed(1) + '°';
}

/** A safety zone edge, as a share of the field from its centre. */
function showEdge(s) {
  const v = Number($('input', s).value);
  const full = Math.abs(v) === 100 && (v > 0) === /right|top/.test(s.dataset.edge);
  $('b', s).textContent = full ? 'field edge' : `${v > 0 ? '+' : ''}${v}%`;
}

function showSlider(s) {
  const v = Number($('input', s).value);
  $('b', s).textContent = (v > 0 ? '+' : '') + v.toFixed(3);
}

/** Calls fn at most every `ms` while events keep coming, and once more after the last. */
function throttle(fn, ms) {
  let last = 0, timer = null;
  return (...args) => {
    const wait = last + ms - Date.now();
    clearTimeout(timer);
    if (wait <= 0) { last = Date.now(); fn(...args); } else timer = setTimeout(() => { last = Date.now(); fn(...args); }, wait);
  };
}

function wireGeometry() {
  const send = (which, value) => api('POST', '/api/control', { action: 'distort', which, value }).catch((e) => toast(e.message));
  $$('#geometry .slider').forEach((s) => {
    const input = $('input', s);
    const live = throttle(() => send(s.dataset.which, Number(input.value)), 80);
    input.addEventListener('input', () => { s.dragging = true; showSlider(s); live(); });
    input.addEventListener('change', () => { s.dragging = false; live(); input.blur(); });
  });
  $('#take-grid').onclick = () => takeContent({ kind: 'pattern', name: 'grid' });
  const shift = (us) => api('POST', '/api/control', { action: 'shift', us: Math.round(us) }).catch((e) => toast(e.message));
  const slider = $('#shift');
  const live = throttle(() => shift(Number(slider.value)), 80);
  slider.addEventListener('input', () => {
    slider.dragging = true;
    $('#shift-val').textContent = (slider.value > 0 ? '+' : '') + slider.value + ' µs';
    live();
  });
  slider.addEventListener('change', () => { slider.dragging = false; live(); slider.blur(); });
  $('#shift-num').addEventListener('change', (e) => { shift(Number(e.target.value) || 0); e.target.blur(); });
  $('#take-dots').onclick = () => takeContent({ kind: 'pattern', name: 'dots' });
  $('#take-corners').onclick = () => takeContent({ kind: 'pattern', name: 'corners' });
  $('#take-corners-side').onclick = () => takeContent({ kind: 'pattern', name: 'corners-side' });
  const corner = $('#corner');
  const liveCorner = throttle(() => setCorner(Number(corner.value)), 80);
  corner.addEventListener('input', () => { corner.dragging = true; showCorner(corner.value, true, state.now && state.now.pps); liveCorner(); });
  corner.addEventListener('change', () => { corner.dragging = false; liveCorner(); corner.blur(); });
  $('#corner-clear').onclick = () => setCorner(null);
  const calOp = (op, msg) => act(() => api('POST', '/api/control', { action: 'calibration', op }), msg);
  $('#cal-save').onclick = () => calOp('save', 'Calibration saved');
  $('#cal-revert').onclick = () => calOp('revert', 'Reverted');
  $('#cal-forget').onclick = () => {
    if (confirm('Forget the saved calibration and use the config file values?')) calOp('forget', 'Using the config file');
  };
  const rot = $('#rotate'), rotInput = $('input', rot);
  const sendRot = throttle(() => api('POST', '/api/control', { action: 'rotate', degrees: Number(rotInput.value) }).catch((e) => toast(e.message)), 80);
  rotInput.addEventListener('input', () => { rot.dragging = true; showRotation(); sendRot(); });
  rotInput.addEventListener('change', () => { rot.dragging = false; sendRot(); rotInput.blur(); });
  const edges = () => Object.fromEntries($$('#zone .slider').map((s) => [s.dataset.edge.slice(5), Number($('input', s).value) / 100]));
  const sendZone = throttle(() => api('POST', '/api/control', Object.assign({ action: 'zone' }, edges())).catch((e) => toast(e.message)), 80);
  $$('#zone .slider').forEach((s) => {
    const input = $('input', s);
    input.addEventListener('input', () => { s.dragging = true; showEdge(s); sendZone(); });
    input.addEventListener('change', () => { s.dragging = false; sendZone(); input.blur(); });
  });
  $('#zone-clear').onclick = () => act(() => api('POST', '/api/control', { action: 'zone', left: -1, right: 1, bottom: -1, top: 1 }), 'Whole field');
  $('#geometry-reset').onclick = () => act(async () => {
    for (const which of ['keystone_v', 'keystone_h', 'pincushion_x', 'pincushion_y']) await send(which, 0);
  }, 'Geometry reset');
}

// ---------- calibration diagrams ----------

/** The calibration's own geometry, as `calibration.rs` has it, so the pictures beside the
 *  sliders show exactly what the laser will do. Points are [x, y] in the field, +y up. */
const CAL_MATH = {
  keystone: ([x, y], kh, kv) => {
    const w = 1 + kh * x + kv * y, m = 1 - Math.abs(kh) - Math.abs(kv);
    return [x * m / w, y * m / w];
  },
  pincushion: ([x, y], px, py) => [x * (1 + px * y * y) / (1 + Math.max(px, 0)), y * (1 + py * x * x) / (1 + Math.max(py, 0))],
  rotate: ([x, y], deg) => {
    const a = deg * Math.PI / 180, c = Math.cos(a), s = Math.sin(a);
    return [x * c - y * s, x * s + y * c];
  },
};

/** Lines from a to b in short steps, so bends show once they're mapped. */
function calLine(a, b) {
  return Array.from({ length: 17 }, (_, i) => [a[0] + (b[0] - a[0]) * i / 16, a[1] + (b[1] - a[1]) * i / 16]);
}

/** The test pictures: a square with a cross (the grid pattern, in small), and an F, which
 *  shows which way round it is. */
const CAL_FIGURES = {
  grid: [[-0.8, -0.8], [0.8, -0.8], [0.8, 0.8], [-0.8, 0.8]].flatMap((p, i, a) => [calLine(p, a[(i + 1) % 4])])
    .concat([calLine([-0.8, 0], [0.8, 0]), calLine([0, -0.8], [0, 0.8])]),
  f: [calLine([-0.3, -0.7], [-0.3, 0.7]), calLine([-0.3, 0.7], [0.4, 0.7]), calLine([-0.3, 0.05], [0.25, 0.05])],
};

/** What each picture shows: the figure, how the slider's end changes it, and in words. */
const CAL_DIAGRAMS = {
  keystone_v: { fig: 'grid', map: (p, v) => CAL_MATH.keystone(p, 0, v), say: ['bottom edge narrower', 'top edge narrower'] },
  keystone_h: { fig: 'grid', map: (p, v) => CAL_MATH.keystone(p, v, 0), say: ['left edge shorter', 'right edge shorter'] },
  pincushion_x: { fig: 'grid', map: (p, v) => CAL_MATH.pincushion(p, v, 0), say: ['middle of the sides pushed out', 'middle of the sides pulled in'] },
  pincushion_y: { fig: 'grid', map: (p, v) => CAL_MATH.pincushion(p, 0, v), say: ['middle of the top and bottom pushed out', 'middle of the top and bottom pulled in'] },
  rotate: { fig: 'f', map: (p, v) => CAL_MATH.rotate(p, v), at: [-25, 25], say: ['turned clockwise', 'turned counterclockwise'] },
  size: { fig: 'grid', map: ([x, y], v) => [x * v, y * v], at: [0.3, 1], say: ['smaller, about the centre', 'full size'] },
};

const svgPath = (lines) => lines.map((l) => 'M' + l.map(([x, y]) => `${x.toFixed(3)} ${(-y).toFixed(3)}`).join('L')).join('');

/** Fills in the pictures beside the calibration sliders. Each slider end shows the test
 *  figure as the laser sends it at that end (the plain figure dashed behind it); each
 *  safety zone edge shows the edge it moves and the part kept dark. */
function drawCalDiagrams() {
  $$('.diag[data-diag]').forEach((el) => {
    const d = CAL_DIAGRAMS[el.dataset.diag];
    const input = $('input', el.parentNode);
    const end = Number(el.dataset.end) > 0 ? 1 : 0;
    const v = d.at ? d.at[end] : Number(end ? input.max : input.min);
    const fig = CAL_FIGURES[d.fig];
    const ref = d.fig === 'grid' ? `<path class="ref" d="${svgPath(fig.slice(0, 4))}"/>` : '';
    el.innerHTML = `<svg viewBox="-1 -1 2 2" aria-hidden="true">${ref}<path d="${svgPath(fig.map((l) => l.map((p) => d.map(p, v))))}"/></svg>`;
    el.title = `${end ? '+' : '−'}: ${d.say[end]}`;
  });
  $$('.diag[data-zone]').forEach((el) => {
    const edge = el.dataset.zone;
    // The zone with this one edge pulled in; outside it, shaded.
    const z = { left: -0.9, right: 0.9, bottom: -0.9, top: 0.9 };
    z[edge] = { left: -0.3, right: 0.3, bottom: -0.3, top: 0.3 }[edge];
    const [x0, x1, y0, y1] = [z.left, z.right, -z.top, -z.bottom];
    const dark = { left: [-0.9, -0.9, 0.6, 1.8], right: [0.3, -0.9, 0.6, 1.8], bottom: [-0.9, 0.3, 1.8, 0.6], top: [-0.9, -0.9, 1.8, 0.6] }[edge];
    const line = { left: [x0, y0, x0, y1], right: [x1, y0, x1, y1], bottom: [x0, y1, x1, y1], top: [x0, y0, x1, y0] }[edge];
    el.innerHTML = `<svg viewBox="-1 -1 2 2" aria-hidden="true"><rect class="ref" x="-0.9" y="-0.9" width="1.8" height="1.8"/>`
      + `<rect class="dark" x="${dark[0]}" y="${dark[1]}" width="${dark[2]}" height="${dark[3]}"/>`
      + `<rect class="zone" x="${x0}" y="${y0}" width="${x1 - x0}" height="${y1 - y0}"/>`
      + `<line class="edge" x1="${line[0]}" y1="${line[1]}" x2="${line[2]}" y2="${line[3]}"/></svg>`;
    el.title = `The ${edge} edge: the laser is off beyond it`;
  });
}

// ---------- scope ----------

const scope = { canvas: null, ctx: null, queue: [], last: null, showBlank: false, view: 'floor', socket: null };

const VIEW_LABELS = {
  floor: ['On the wall', 'What the audience sees: the content, rectified (calibration taken out).'],
  dac: ['To the mirrors (calibrated)', 'What the DAC sends, as it lands from the mirrors: rotation, scale, offset, keystone, pincushion and laser timing applied; the flips and swap, which only undo the wiring, left out. Dashed box = mirror range; red = safety zone.'],
};

/** For the mirror view: a DAC point as it lands from the mirrors. The flips and swap put
 *  right how the galvos are wired, so the beam lands the other way round from the numbers
 *  sent: undone here (flips first, then the swap: the reverse of the calibration's order). */
function mirrorward(x, y) {
  const c = state.now && state.now.calibration;
  if (!c) return [x, y];
  if (c.flip_x) x = -x;
  if (c.flip_y) y = -y;
  return c.swap_xy ? [y, x] : [x, y];
}

/** 'floor' everywhere except the Setup tab, which shows the calibrated DAC output. */
function setScopeView(view) {
  if (view === scope.view) return;
  scope.view = view;
  // Blanked moves (dim) only in Setup's "to the mirrors" view, where the travel matters.
  scope.showBlank = view === 'dac';
  scope.queue = [];
  scope.last = null;
  if (scope.ctx) {
    scope.ctx.fillStyle = '#020403';
    scope.ctx.fillRect(0, 0, scope.canvas.width, scope.canvas.height);
  }
  const label = $('#scope-view');
  label.textContent = VIEW_LABELS[view][0];
  label.title = VIEW_LABELS[view][1];
  label.className = 'scope-label ' + view;
  label.hidden = view === 'floor';
  if (scope.socket && scope.socket.readyState === WebSocket.OPEN) scope.socket.send(view);
}

function setupScope() {
  const c = $('#scope');
  scope.canvas = c;
  scope.ctx = c.getContext('2d');
  const fit = () => {
    const dpr = window.devicePixelRatio || 1;
    c.width = Math.round(c.clientWidth * dpr);
    c.height = Math.round(c.clientHeight * dpr);
  };
  new ResizeObserver(fit).observe(c);
  fit();
  // Sticky things sit under the header bar, whose height changes as it wraps.
  const bar = $('.bar');
  new ResizeObserver(() => document.documentElement.style.setProperty('--bar-h', bar.offsetHeight + 'px')).observe(bar);
  // Scrolled out of sight (one-column layout, or a short window): the scope floats in the
  // corner instead; tap it to go back up.
  const wrap = $('.scope-wrap');
  new IntersectionObserver(([e]) => wrap.classList.toggle('pip', e.intersectionRatio < 0.35),
    { threshold: [0, 0.35, 1] }).observe($('.scope-slot'));
  wrap.addEventListener('click', (e) => {
    if (wrap.classList.contains('pip') && !e.target.closest('label')) $('.scope-slot').scrollIntoView({ behavior: 'smooth', block: 'center' });
  });
  requestAnimationFrame(drawScope);
}

function onPoints(buf) {
  const dv = new DataView(buf);
  for (let o = 0; o + 5 <= buf.byteLength; o += 5) {
    scope.queue.push(dv.getInt16(o, true), dv.getInt16(o + 2, true), dv.getUint8(o + 4));
  }
  // A backgrounded tab stops animating; don't let the queue grow without bound.
  if (scope.queue.length > 60000) scope.queue.splice(0, scope.queue.length - 60000);
}

/** The scope's background colour, which old strokes fade back to. */
const SCOPE_BG = [2, 4, 3];
/** How faint a pixel has to be (levels above the background, every channel) to count as a
 *  leftover shadow rather than part of the live trace. */
const SHADOW_LEVELS = 20;
/** Seconds for the sweep to cover the whole screen once; each pass takes shadows down a
 *  level, so even the brightest of them (20 levels) is black in 20 passes = 28 s. */
const SHADOW_PASS_SECONDS = 1.4;

/**
 * Clears the shadows the fade leaves behind. Fading a quarter of the way to the
 * background each frame stalls a couple of levels above it (in 8-bit colour, a quarter of
 * 2 rounds to nothing), which shows as gray ghosts in a dark room. This walks down the
 * screen a band of rows at a time, stepping faint pixels a level closer to black.
 */
function decayShadows(ctx, w, ht, now) {
  // Ten times a second, not every frame: reading pixels back can stall the graphics.
  if (scope.shadowAt && now - scope.shadowAt < 100) return;
  const rows = Math.max(1, Math.ceil(ht * Math.min(1, (now - (scope.shadowAt || now)) / 1000 / SHADOW_PASS_SECONDS)));
  scope.shadowAt = now;
  const y = scope.shadowRow || 0;
  const band = Math.min(rows, ht - y);
  if (band <= 0 || w <= 0) {
    scope.shadowRow = 0;
    return;
  }
  const img = ctx.getImageData(0, y, w, band);
  const d = img.data;
  const [br, bg, bb] = SCOPE_BG;
  let changed = false;
  for (let i = 0; i < d.length; i += 4) {
    const r = d[i], g = d[i + 1], b = d[i + 2];
    if ((r > br || g > bg || b > bb) && r <= br + SHADOW_LEVELS && g <= bg + SHADOW_LEVELS && b <= bb + SHADOW_LEVELS) {
      d[i] = r > br ? r - 1 : br;
      d[i + 1] = g > bg ? g - 1 : bg;
      d[i + 2] = b > bb ? b - 1 : bb;
      changed = true;
    }
  }
  if (changed) ctx.putImageData(img, 0, y);
  scope.shadowRow = y + band >= ht ? 0 : y + band;
}

/** Phosphor-style: old strokes fade, new ones add light; their shadows are gone in 30 s. */
function drawScope(now) {
  const { canvas, ctx } = scope;
  const w = canvas.width, ht = canvas.height;
  ctx.globalCompositeOperation = 'source-over';
  ctx.fillStyle = `rgba(${SCOPE_BG.join(', ')}, 0.25)`;
  ctx.fillRect(0, 0, w, ht);
  decayShadows(ctx, w, ht, now || performance.now());
  if (scope.view === 'dac') {
    ctx.setLineDash([4, 6]);
    ctx.lineWidth = 1;
    ctx.strokeStyle = 'rgba(255, 176, 32, 0.35)';
    ctx.strokeRect(0.5, 0.5, w - 1, ht - 1);
    const c = state.now && state.now.calibration;
    if (c && (c.clip_left > -1 || c.clip_right < 1 || c.clip_bottom > -1 || c.clip_top < 1)) {
      const zx = (v) => (v * 0.5 + 0.5) * w, zy = (v) => (0.5 - v * 0.5) * ht;
      // The zone is in DAC numbers too: its corners land where the mirrors put them.
      const [ax, ay] = mirrorward(c.clip_left, c.clip_bottom), [bx, by] = mirrorward(c.clip_right, c.clip_top);
      ctx.strokeStyle = 'rgba(255, 59, 59, 0.7)';
      ctx.lineWidth = 1.5;
      ctx.strokeRect(zx(Math.min(ax, bx)), zy(Math.max(ay, by)), Math.abs(zx(bx) - zx(ax)), Math.abs(zy(by) - zy(ay)));
    }
    ctx.setLineDash([]);
  }

  const q = scope.queue;
  scope.queue = [];
  if (q.length) {
    const sx = (v) => (v / 32767 * 0.5 + 0.5) * w;
    const sy = (v) => (0.5 - v / 32767 * 0.5) * ht;
    const lit = new Path2D();
    const dark = new Path2D();
    let p = scope.last;
    const turn = scope.view === 'dac';
    for (let i = 0; i < q.length; i += 3) {
      const [qx, qy] = turn ? mirrorward(q[i], q[i + 1]) : [q[i], q[i + 1]];
      const x = sx(qx), y = sy(qy), d = q[i + 2];
      if (p) {
        const path = d > 0 && p[2] > 0 ? lit : scope.showBlank ? dark : null;
        if (path) { path.moveTo(p[0], p[1]); path.lineTo(x, y); }
      }
      p = [x, y, d];
    }
    scope.last = p;
    ctx.globalCompositeOperation = 'lighter';
    ctx.lineCap = 'round';
    ctx.lineWidth = Math.max(1.5, w / 320);
    ctx.strokeStyle = 'rgba(54, 255, 0, 0.8)'; // the 520 nm beam
    ctx.stroke(lit);
    if (scope.showBlank) {
      ctx.lineWidth = 1;
      ctx.strokeStyle = 'rgba(120, 140, 130, 0.35)';
      ctx.stroke(dark);
    }
  }
  requestAnimationFrame(drawScope);
}

function connect() {
  const ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws');
  ws.binaryType = 'arraybuffer';
  scope.socket = ws;
  ws.onopen = () => {
    linked = true;
    renderStatus();
    ws.send(scope.view);
  };
  ws.onmessage = (m) => {
    if (typeof m.data === 'string') renderNow(JSON.parse(m.data));
    else onPoints(m.data);
  };
  ws.onclose = () => {
    linked = false;
    renderStatus();
    renderBeacons([]);
    $('#now-label').textContent = 'disconnected — retrying';
    setTimeout(connect, 1500);
  };
}

// ---------- wiring ----------

function wire() {
  $$('.tabs button').forEach((b) => b.addEventListener('click', () => {
    $$('.tabs button').forEach((x) => x.classList.toggle('active', x === b));
    $$('.tab').forEach((t) => { t.hidden = t.id !== 'tab-' + b.dataset.tab; });
    setScopeView(b.dataset.tab === 'setup' ? 'dac' : 'floor');
    netPoll(b.dataset.tab === 'setup');
  }));

  $('#prev').onclick = () => control('prev');
  $('#next-btn').onclick = () => control('next');
  $('#hold').onclick = playPause;
  setIcon($('#prev'), 'prev');
  setIcon($('#next-btn'), 'next');
  setIcon($('#hold'), 'pause');
  setIcon($('#blackout'), 'stop');
  $('#blackout').onclick = () => control('blackout', { on: !(state.now && state.now.blackout) });
  const size = $('#size');
  size.addEventListener('input', () => { $('#size-val').textContent = size.value + '%'; });
  size.addEventListener('change', () => {
    control('size', { percent: Number(size.value) });
    size.blur();
  });
  const rest = $('#rest');
  rest.addEventListener('input', () => showRest(Number(rest.value)));
  rest.addEventListener('change', () => {
    control('rest', { percent: Number(rest.value) });
    rest.blur();
  });

  const ed = $('#editor');
  wirePad();
  $('#add-item').onclick = () => openEditor(null);
  $('#editor-cancel').onclick = closeEditor;
  $('#editor-take').onclick = () => takeContent(Object.assign(contentWithEffects(), { scale: editorScale() }, editorSmoothing() === undefined ? {} : { smoothing: editorSmoothing() }));
  ed.kind.addEventListener('change', () => {
    ed.seconds.value = DEFAULT_SECONDS[ed.kind.value];
    pad.auto = true; // new content, new smoothing
    $('#fx').hidden = ed.kind.value === 'group';
    setPadKind(ed.kind.value);
    setKind(ed.kind.value);
    ed.elements.smoothing.value = defaultSmoothing(editorKind());
  });
  ed.addEventListener('input', (e) => {
    // An item on its animation's own smoothing moves to the new animation's.
    if (e.target.name === 'name' && ed.kind.value === 'animation') {
      if (!pad.auto && Number(ed.elements.smoothing.value) === defaultSmoothing({ kind: 'animation', name: pad.anim })) {
        ed.elements.smoothing.value = defaultSmoothing(editorKind());
        placeThumb();
      }
      pad.anim = e.target.value;
    }
    if (e.target.name === 'look_height' && ed.elements.look_speed) ed.elements.look_speed.dispatchEvent(new Event('input'));
    if (e.target.name !== 'seconds' && e.target.name !== 'enabled') updatePreview();
  });
  ed.addEventListener('submit', (e) => {
    e.preventDefault();
    const fx = ed.kind.value === 'group' ? null : collectEffects();
    const body = { enabled: ed.enabled.checked, seconds: Number(ed.seconds.value) || 0, scale: editorScale(), content: collectContent() };
    if (fx) body.effects = fx;
    const base = listPath(editingGroup);
    act(async () => {
      await autoSmoothed();
      const smoothing = ed.kind.value === 'group' ? undefined : editorSmoothing();
      if (smoothing !== undefined) body.smoothing = smoothing;
      if (editing) await api('PUT', `${base}/items/${encodeURIComponent(editing.id)}`, Object.assign({ id: editing.id }, body));
      else await api('POST', `${base}/items`, body);
      closeEditor();
    }, 'Saved');
  });

  const quick = (kind) => {
    const text = $('#quick-text').value.trim();
    if (text) takeContent({ kind, text });
  };
  $('#quick-show').onclick = () => quick('text');
  $('#quick-marquee').onclick = () => quick('marquee');
  $('#quick-text').addEventListener('keydown', (e) => { if (e.key === 'Enter') quick('text'); });

  const ne = $('#new-event');
  $('[data-when="start"]', ne).replaceChildren(...utcFields('start', 'Starts'));
  $('[data-when="end"]', ne).replaceChildren(...utcFields('end', 'Ends'));
  showUtcNow();
  setInterval(showUtcNow, 1000);
  ne.addEventListener('submit', (e) => {
    e.preventDefault();
    act(async () => {
      await api('POST', '/api/events', { name: ne.elements.name.value, start: utcValue(ne, 'start'), end: utcValue(ne, 'end') });
      ne.reset();
    }, 'Event added');
  });

  const ng = $('#new-group');
  ng.addEventListener('submit', (e) => {
    e.preventDefault();
    act(async () => {
      await api('POST', '/api/groups', { name: ng.elements.name.value, shuffle: ng.shuffle.checked });
      ng.reset();
    }, 'Group added');
  });

  const nb = $('#new-board');
  nb.addEventListener('submit', (e) => {
    e.preventDefault();
    act(async () => {
      await api('POST', '/api/boards', { title: nb.elements.title.value, unit: nb.unit.value, ascending: nb.ascending.checked });
      nb.reset();
    }, 'Board added');
  });

  const up = $('#upload');
  up.addEventListener('submit', (e) => {
    e.preventDefault();
    act(async () => {
      await api('POST', '/api/media', new FormData(up));
      up.reset();
    }, 'Uploaded');
  });

  $('#groups-fold').onclick = () => $$('#groups .group-card').forEach((c) => setCollapsed(c, true));
  $('#groups-unfold').onclick = () => $$('#groups .group-card').forEach((c) => setCollapsed(c, false));

  $('#take-ilda').onclick = () => takeContent({ kind: 'pattern', name: 'ilda' });
  $('#take-grid-pattern').onclick = () => takeContent({ kind: 'pattern', name: 'grid' });
  const cal = $('#cal');
  cal.addEventListener('submit', (e) => {
    e.preventDefault();
    const n = (k) => Number(cal.elements[k].value);
    act(async () => {
      await api('POST', '/api/control', { action: 'scale', x: n('scale_x'), y: n('scale_y') });
      await api('POST', '/api/control', { action: 'offset', x: n('offset_x'), y: n('offset_y') });
    }, 'Applied');
  });
  $$('[data-flip]', cal).forEach((b) => { b.onclick = () => control('flip', { axis: b.dataset.flip }); });
  $('#swap').onclick = () => control('swap');
}

wire();
wireGeometry();
drawCalDiagrams();
wireBackup();
wireNetwork();
wirePassword();
wireSignals();
setupScope();
$('#scope-view').title = VIEW_LABELS.floor[1];
renderStatus();
setInterval(blinkBeacons, 30);
connect();
refresh().catch((e) => toast(e.message));
setInterval(() => refresh(true).catch(() => {}), 5000);
