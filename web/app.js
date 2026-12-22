'use strict';
const $ = (s) => document.querySelector(s);
const app = $('#app'), layer = $('#layer');

/* ---------- 基础 ---------- */
function h(tag, props, ...kids) {
  const [t, ...cls] = tag.split('.');
  const el = document.createElement(t || 'div');
  if (cls.length) el.className = cls.join(' ');
  for (const [k, v] of Object.entries(props || {})) {
    if (k.startsWith('on')) el[k] = v;
    else if (k === 'class') el.className += ' ' + v;
    else if (k in el && k !== 'list') el[k] = v;
    else if (v != null) el.setAttribute(k, v);
  }
  el.append(...kids.flat(9).filter((x) => x != null && x !== false));
  return el;
}
const NS = 'http://www.w3.org/2000/svg';
function s(tag, props, ...kids) {
  const el = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(props || {})) el.setAttribute(k, v);
  el.append(...kids);
  return el;
}
const ICONS = {
  check: 'M5 12.500l4.500 4.500L19 7.500', alert: 'M12 7v6M12 16.800v.1', pause: 'M9 7v10M15 7v10', plus: 'M12 5v14M5 12h14', close: 'M6 6l12 12M18 6L6 18',
  back: 'M14.500 5.500L8 12l6.500 6.500', trash: 'M5 7h14M10 7V4.500h4V7M7 7l.8 12.500h8.400L17 7', edit: 'M5 19l.8-3.800L16 5l3 3L8.800 18.200 5 19z', out: 'M10 5H5.500v14H10M10 12h9M15.500 8.500L19 12l-3.500 3.500',
  info: 'M12 11v5M12 8v.1M12 3.500a8.500 8.500 0 100 17 8.500 8.500 0 000-17z', pulse: 'M3 12h4.500l3-7 4 14 2.800-7H21',
};
const icon = (n, size = 18, w = 1.9) => s('svg', { viewBox: '0 0 24 24', width: size, height: size, fill: 'none', stroke: 'currentColor', 'stroke-width': w, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' }, s('path', { d: ICONS[n] }));

async function post(path, body) {
  let r;
  try {
    r = await fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Life': '1' }, body: JSON.stringify(body || {}) });
  } catch { throw new Error('连不上服务'); }
  const j = await r.json().catch(() => ({ error: '服务的回复无效' }));
  if (r.status === 401) { showLogin(); throw new Error('请重新登录'); }
  if (!j.ok) throw new Error(j.error);
  return j.result;
}
const call = (method, params) => post('/api/call', { method, params });

let toastTimer;
function toast(msg, bad) {
  const t = $('#toast');
  t.textContent = msg;
  t.className = 'on' + (bad ? ' bad' : '');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.className = ''), bad ? 5000 : 2200);
}
/** 按钮忙时禁用 */
async function busy(btn, f) {
  btn.disabled = true;
  try { return await f(); } finally { btn.disabled = false; }
}
function info(text) {
  return h('button.info', { type: 'button', 'aria-label': '说明', onclick(e) {
    e.preventDefault(); e.stopPropagation();
    const had = $('.pop'); had?.remove(); if (had?.owner === this) return;
    const p = h('div.pop', null, text), b = this.getBoundingClientRect();
    p.owner = this;
    document.body.append(p);
    p.style.left = Math.max(12, Math.min(b.left - 20, innerWidth - p.offsetWidth - 12)) + 'px';
    p.style.top = (b.bottom + p.offsetHeight + 14 > innerHeight ? b.top - p.offsetHeight - 8 : b.bottom + 8) + 'px';
  } }, icon('info', 15));
}
document.addEventListener('click', () => $('.pop')?.remove());
document.addEventListener('scroll', () => $('.pop')?.remove(), true);

/* ---------- 格式 ---------- */
const two = (n) => String(n).padStart(2, '0');
function when(t, full) {
  const d = new Date(t), n = new Date(state ? state.now : Date.now());
  const hm = two(d.getHours()) + ':' + two(d.getMinutes());
  if (!full && d.toDateString() === n.toDateString()) return hm;
  return (d.getFullYear() !== n.getFullYear() ? d.getFullYear() + '-' : '') + two(d.getMonth() + 1) + '-' + two(d.getDate()) + ' ' + hm;
}
function span(ms) {
  const x = Math.max(0, Math.round(ms / 1000));
  if (x < 60) return x + ' 秒';
  if (x < 3600) return Math.floor(x / 60) + ' 分钟';
  if (x < 86400) return Math.floor(x / 3600) + ' 小时 ' + Math.floor(x / 60) % 60 + ' 分';
  return Math.floor(x / 86400) + ' 天 ' + Math.floor(x / 3600) % 24 + ' 小时';
}
/** 没到 100% 就不显示成 100% */
const pct = (ok, n) => (!n ? '—' : ok === n ? '100%' : Math.min(99.99, Math.floor(ok / n * 10000) / 100).toFixed(2) + '%');
const size = (b) => (b < 1048576 ? Math.max(1, Math.round(b / 1024)) + ' KB' : (b / 1048576).toFixed(1) + ' MB');

/* ---------- 状态与路由 ---------- */
let state = null, seen = '', timer = 0, hours = 24;
const route = () => location.hash.slice(2).split('/');

async function refresh() {
  clearTimeout(timer);
  try {
    const old = state?.version;
    state = await call('state');
    if (old && old !== state.version) return location.reload(); // 程序更新了，换上新页面
    const key = JSON.stringify({ ...state, now: 0 });
    if (key !== seen) { seen = key; live(); }
  } catch (e) {
    if ($('.login')) return;
    if (!state?.update.busy) toast(e.message, true); // 更新时重启会断开几秒
  }
  timer = setTimeout(() => (document.hidden ? (timer = 0) : refresh()), 4000);
}
document.addEventListener('visibilitychange', () => { if (!document.hidden && !timer && state) refresh(); });

/** 数据变了：正在填表的页面不重画 */
function live() {
  const [p] = route();
  if (!$('main')) return draw();
  if (p === 'settings') drawVersion();
  if (p === 'mail' || p === 'settings') return drawNav();
  draw();
}
function draw() {
  if (!state) return;
  const [p, id] = route();
  $('.pop')?.remove();
  const page = p === 'mail' ? mailPage() : p === 'settings' ? settingsPage() : p === 'm' ? detailPage(+id) : homePage();
  app.replaceChildren(h('div.wrap', null, h('header', null), h('main', null, page)));
  drawNav();
}
function drawNav() {
  const [p] = route();
  const tab = (key, label, dot) => h('button', { class: (p || 'home') === key || (key === 'home' && p === 'm') ? 'on' : '', onclick: () => (location.hash = '#/' + (key === 'home' ? '' : key)) }, label, dot && h('i'));
  $('header')?.replaceChildren(
    h('div.brand', null, h('img', { src: '/icon.svg', alt: '' }), h('span', null, 'LemonLifeMonitoring')),
    h('nav', null, tab('home', '监控'), tab('mail', '邮件', !state.mailReady || state.mailError), tab('settings', '设置')),
    h('button.icon', { title: '退出登录', 'aria-label': '退出登录', async onclick() { await post('/api/logout').catch(() => {}); showLogin(); } }, icon('out')),
  );
}
window.onhashchange = () => { closeLayer(); scrollTo(0, 0); draw(); };

/* ---------- 监控列表 ---------- */
function problem(m) {
  const last = m.recent[0];
  if (m.status === 'paused') return '已停用';
  if (m.status === 'down') return (last?.[4] || '异常') + ' · 已持续 ' + span(state.now - m.since);
  if (m.status === 'checking') return '失败 ' + m.fails + ' 次，复查中 · ' + (last?.[4] || '');
  if (m.status === 'pending') return '等待首次检查';
  const n = m.conf.requests.length;
  return n > 1 ? n + ' 个请求随机检查' : m.conf.requests[0].url;
}
function ticks(m) {
  const list = m.recent.slice().reverse();
  return h('div.ticks', null, Array.from({ length: 40 - list.length }, () => h('i')), list.map((c) => h('i.' + (c[1] ? 'ok' : 'no'), { title: when(c[0], true) + '  ' + (c[1] ? c[3] + ' ms' : c[4]) })));
}
function homePage() {
  const list = state.monitors, active = list.filter((m) => m.status !== 'paused'), down = active.filter((m) => m.status === 'down').length, wait = active.filter((m) => m.status === 'checking').length;
  const add = () => editor();
  if (!list.length) return h('div.empty', null, icon('pulse', 42, 1.5), h('div', null, '还没有监控项'), h('button.btn.main', { onclick: add }, icon('plus', 16, 2.4), '添加监控'));
  const rank = { down: 0, checking: 1, pending: 2, up: 2, paused: 3 };
  return [
    h('div.hero', null,
      h('div.orb' + (down ? '.bad' : wait ? '.warn' : active.length ? '' : '.idle'), null, icon(down || wait ? 'alert' : active.length ? 'check' : 'pause', 30, 2.6)),
      h('div', null, h('h1', null, down ? down + ' 项异常' : wait ? wait + ' 项复查中' : active.length ? '全部正常' : '都已停用'), h('p', null, '共 ' + list.length + ' 项，' + active.length + ' 项在检查')),
      h('button.btn.main', { onclick: add }, icon('plus', 16, 2.4), h('span.hide', null, '添加监控'))),
    mailNotice(),
    h('div.list', null, list.slice().sort((a, b) => rank[a.status] - rank[b.status]).map((m) => {
      const last = m.recent[0];
      return h('button.row.' + m.status, { onclick: () => (location.hash = '#/m/' + m.conf.id) },
        h('span.dot.' + m.status), h('div', null, h('b.ell', null, m.conf.name), h('small.ell', null, problem(m))), ticks(m),
        h('div.cell.num.up24', null, pct(m.day[1], m.day[0]), h('em', null, '24 小时')),
        h('div.cell.num', null, last && last[1] ? last[3] + ' ms' : '—', h('em', null, last ? when(last[0]) : '耗时')));
    })),
  ];
}
function mailNotice() {
  const text = !state.mailReady ? '还没配置邮件，出故障时不会通知' : state.mailError ? '上次邮件有问题：' + state.mailError : '';
  return text && h('div.notice', null, icon('alert'), h('span', null, text), h('button.btn.sm', { onclick: () => (location.hash = '#/mail') }, '去配置'));
}

/* ---------- 详情 ---------- */
let hist = null;
function detailPage(id) {
  const m = state.monitors.find((x) => x.conf.id === id);
  if (!m) return h('div.empty', null, '这个监控项不存在');
  const c = m.conf, last = m.recent[0];
  const label = { up: '正常', down: '异常', checking: '复查中', paused: '已停用', pending: '等待检查' }[m.status];
  const tone = { up: 'good', down: 'bad-t', checking: 'warn-t' }[m.status] || '';
  const stat = (k, v, cls) => h('div.stat', null, h('span', null, k), h('b.num.ell', { class: cls || '' }, v));
  const slot = h('div');
  const fill = () => slot.replaceChildren(...historyView(hist.data));
  if (hist?.id === id && hist.hours === hours) fill();
  call('history', { id, hours }).then((d) => { hist = { id, hours, data: d }; if (slot.isConnected && !slot.querySelector('.tip')) fill(); }).catch((e) => toast(e.message, true));
  return [
    h('div.top', null,
      h('button.icon', { 'aria-label': '返回', onclick: () => (location.hash = '#/') }, icon('back', 22)),
      h('span.dot.' + m.status), h('h1.ell', null, c.name), h('div.sp'),
      h('button.switch', { type: 'button', role: 'switch', 'aria-checked': String(c.enabled), 'aria-label': '启用', title: c.enabled ? '停用' : '启用', async onclick() {
        await busy(this, () => call('monitor.save', { monitor: { ...c, enabled: !c.enabled } })).catch((e) => toast(e.message, true)); refresh();
      } }),
      h('button.btn', { 'aria-label': '编辑', onclick: () => editor(c) }, icon('edit', 16), h('span.hide', null, '编辑')),
      h('button.btn.red', { 'aria-label': '删除', onclick: () => confirmBox('删除「' + c.name + '」？', '它的检查历史会一起删掉，不能恢复。', '删除', async () => { await call('monitor.delete', { id }); location.hash = '#/'; refresh(); }) }, icon('trash', 16))),
    h('div.stats', null, stat('状态', label, tone), stat('24 小时可用率', pct(m.day[1], m.day[0])),
      stat('最近耗时', last && last[1] ? [last[3], h('u', null, 'ms')] : '—'), stat(m.status === 'down' ? '已持续' : '上次检查', m.status === 'down' ? span(state.now - m.since) : last ? when(last[0]) : '—')),
    last && !last[1] && c.enabled && h('div.notice', null, icon('alert'), h('span', null, last[4])),
    slot,
    h('div.card', null, h('h2', null, '请求'), h('div.reqs', null, c.requests.map((r) => h('div.req', null, h('span.tag', null, r.method), h('span.ell', { title: r.url }, r.url), h('span', null, r.expect))))),
  ];
}
const RANGES = [[24, '24 小时'], [168, '7 天'], [720, '30 天'], [2160, '90 天'], [8760, '1 年']];
function historyView(d) {
  const by = new Map(d.buckets.map((b) => [b[0], b]));
  const max = Math.max(10, ...d.buckets.map((b) => b[3] || 0)) * 1.12;
  const X = (i) => (i + 0.5) / 90 * 900, Y = (v) => 160 - v / max * 150;
  // 中间没数据就断开，不连假线
  let line = '', area = '', run = [];
  const flush = () => {
    if (run.length === 1) run.push([run[0][0] + 4, run[0][1]]);
    if (run.length) {
      const p = run.map(([x, y]) => x.toFixed(1) + ' ' + y.toFixed(1)).join('L');
      line += 'M' + p; area += 'M' + run[0][0].toFixed(1) + ' 170L' + p + 'L' + run[run.length - 1][0].toFixed(1) + ' 170Z';
    }
    run = [];
  };
  for (let i = 0; i < 90; i++) { const b = by.get(i); b && b[3] != null ? run.push([X(i), Y(b[3])]) : flush(); }
  flush();
  const total = d.buckets.reduce((a, b) => a + b[1], 0), ok = d.buckets.reduce((a, b) => a + b[2], 0);
  const svg = s('svg', { viewBox: '0 0 900 170', preserveAspectRatio: 'none' },
    s('defs', {}, s('linearGradient', { id: 'lg', gradientUnits: 'userSpaceOnUse', x1: 0, x2: 900, y1: 0, y2: 0 }, s('stop', { 'stop-color': '#ffe73c' }), s('stop', { offset: 1, 'stop-color': '#5ad94c' })),
      s('linearGradient', { id: 'fg', x1: 0, x2: 0, y1: 0, y2: 1 }, s('stop', { 'stop-color': '#ace044', 'stop-opacity': 0.26 }), s('stop', { offset: 1, 'stop-color': '#ace044', 'stop-opacity': 0 }))),
    ...[10, 85, 160].map((y) => s('path', { d: 'M0 ' + y + 'H900', stroke: '#ffffff0f', 'vector-effect': 'non-scaling-stroke' })),
    s('path', { d: area, fill: 'url(#fg)' }), s('path', { d: line, fill: 'none', stroke: 'url(#lg)', 'stroke-width': 2, 'stroke-linejoin': 'round', 'stroke-linecap': 'round', 'vector-effect': 'non-scaling-stroke' }));
  const chart = h('div.chart', null, svg, total > 0 && h('span.y.max.num', null, Math.round(max) + ' ms'));
  const hover = (e) => {
    const r = chart.getBoundingClientRect(), i = Math.max(0, Math.min(89, Math.floor((e.clientX - r.left) / r.width * 90))), b = by.get(i);
    leave();
    const x = (i + 0.5) / 90 * r.width, t = d.from + i * d.step;
    const tip = h('div.tip.num', null, h('b', null, b ? (b[3] != null ? '平均 ' + b[3] + ' ms' : '全部失败') : '没有检查'), when(t, true) + ' 起 ' + span(d.step), b && b[2] < b[1] && h('div.bad-t', null, '失败 ' + (b[1] - b[2]) + ' / ' + b[1] + ' 次'));
    const cross = h('div.cross');
    chart.append(cross, tip);
    cross.style.left = x + 'px';
    tip.style.left = Math.max(tip.offsetWidth / 2, Math.min(r.width - tip.offsetWidth / 2, x)) + 'px';
  };
  const leave = () => chart.querySelectorAll('.tip,.cross').forEach((n) => n.remove());
  const plot = h('div', { onpointermove: hover, onpointerdown: hover, onpointerleave: leave }, chart,
    h('div.strip', null, Array.from({ length: 90 }, (_, i) => { const b = by.get(i); return h('i' + (!b ? '' : b[2] === b[1] ? '.ok' : b[2] ? '.part' : '.no')); })));
  const keep = state.retention * 24;
  return [
    h('div.card', null,
      h('div.head', null, h('h2', null, '响应耗时'), h('div.seg', null, RANGES.filter(([n], i) => !keep || !i || n <= keep || RANGES[i - 1][0] < keep).map(([n, t]) => h('button', { class: n === hours ? 'on' : '', onclick() { hours = n; draw(); } }, t)))),
      plot, h('div.axis.num', null, h('span', null, when(d.from, true)), h('span', null, '可用率 ' + pct(ok, total) + ' · 共 ' + total + ' 次'), h('span', null, '现在'))),
    h('div.card', null, h('h2', null, '故障记录'), d.incidents.length ? d.incidents.map((x) => h('div.inc', null, h('span.dot', { class: x.end ? '' : 'down' }),
      h('div', null, h('div', null, x.err), h('small.ell', { title: x.req }, x.req)),
      h('div.r.num', null, h('div', null, span((x.end || state.now) - x.start)), h('small', null, when(x.start, true) + (x.end ? '' : ' 起，未恢复'))))) : h('div.none', null, '这段时间没有故障')),
  ];
}

/* ---------- 编辑监控项 ---------- */
function closeLayer() { layer.replaceChildren(); document.body.style.overflow = ''; }
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') { const d = $('.dialog'); if (d) { d.previousSibling.remove(); d.remove(); } else closeLayer(); } });

function confirmBox(title, text, yes, f) {
  const shade = h('div.shade'), close = () => { shade.remove(); box.remove(); };
  shade.style.zIndex = 20;
  shade.onclick = close;
  const box = h('div.dialog', { role: 'alertdialog' }, h('h3', null, title), h('p', null, text), h('div.actions', null, h('button.btn', { onclick: close }, '取消'),
    h('button.btn.solid-red', { onclick() { busy(this, f).then(close, (e) => toast(e.message, true)); } }, yes)));
  layer.append(shade, box);
  box.querySelector('.btn').focus();
}
const field = (label, input, tip) => h('label.field', null, h('span', null, label, tip && info(tip)), input);
const unit = (input, u) => h('div.unit', null, input, h('em', null, u));

function editor(old) {
  const m = old ? structuredClone(old) : { id: 0, name: '', enabled: true, interval: 60, timeout: 10, threshold: 2, requests: [] };
  if (!m.requests.length) m.requests.push(blank());
  const name = h('input', { value: m.name, maxLength: 60, placeholder: '例如：官网' });
  const num = (v, min, max) => h('input', { type: 'number', value: v, min, max, inputMode: 'numeric' });
  const interval = num(m.interval, 5, 86400), timeout = num(m.timeout, 1, 120), threshold = num(m.threshold, 1, 100);
  const boxes = h('div'), err = h('span.err');
  let forms = [];
  const add = (r) => {
    const f = requestForm(r, () => +timeout.value || 10, () => { forms = forms.filter((x) => x !== f); f.el.remove(); sync(); });
    forms.push(f); boxes.append(f.el); sync();
  };
  const sync = () => forms.forEach((f) => (f.remove.hidden = forms.length === 1));
  m.requests.forEach(add);
  const save = h('button.btn.main', { onclick() {
    err.textContent = '';
    busy(this, async () => {
      const monitor = { ...m, name: name.value, interval: Math.trunc(+interval.value), timeout: Math.trunc(+timeout.value), threshold: Math.trunc(+threshold.value), requests: forms.map((f) => f.read()) };
      const { id } = await call('monitor.save', { monitor });
      closeLayer(); toast('已保存');
      if (!old) location.hash = '#/m/' + id;
      await refresh();
    }).catch((e) => (err.textContent = e.message));
  } }, '保存');
  document.body.style.overflow = 'hidden';
  layer.replaceChildren(h('div.shade', { onclick: closeLayer }), h('div.sheet', { role: 'dialog' },
    h('div.bar', null, old ? '编辑监控' : '添加监控', h('button.icon', { 'aria-label': '关闭', onclick: closeLayer }, icon('close'))),
    h('div.body', null, field('名称', name),
      h('div.cols', null, field('检查间隔', unit(interval, '秒')), field('超时', unit(timeout, '秒')),
        field('连续失败', unit(threshold, '次'), '连续失败到这个次数才算故障并发邮件。失败后会一直复查同一个请求，直到它恢复，再回到随机。')),
      h('div.lab', null, '请求', info('有多个请求时，每次检查随机挑一个发送。')), boxes,
      h('button.btn.sm', { onclick: () => { add(blank()); boxes.lastChild.scrollIntoView({ behavior: 'smooth', block: 'nearest' }); } }, icon('plus', 14, 2.4), '再加一个请求')),
    h('div.actions', null, err, h('button.btn', { onclick: closeLayer }, '取消'), save)));
  if (!old) name.focus();
}
const blank = () => ({ id: 0, method: 'GET', url: '', headers: [], body: '', expect: '200' });

function requestForm(r, timeout, onremove) {
  const method = h('select', { 'aria-label': '方法' }, ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map((x) => h('option', null, x)));
  method.value = r.method;
  const url = h('input', { value: r.url, type: 'url', placeholder: 'https://example.com/health', 'aria-label': '网址', autocomplete: 'off', spellcheck: false });
  const expect = h('input', { value: r.expect, 'aria-label': '成功状态码' });
  const headers = h('textarea', { rows: 3, value: r.headers.map((x) => x.join(': ')).join('\n'), placeholder: 'Content-Type: application/json', spellcheck: false });
  const body = h('textarea', { rows: 4, value: r.body, placeholder: '{"ping": true}', spellcheck: false });
  const more = h('div.more', { hidden: !r.headers.length && !r.body }, h('div', null, h('div.lab', null, '请求头，每行一个'), headers), h('div', null, h('div.lab', null, '请求体'), body));
  const result = h('div.result', { hidden: true });
  const read = () => ({ id: r.id, method: method.value, url: url.value, expect: expect.value, body: body.value, headers: headers.value.split('\n').filter((l) => l.trim()).map((l) => {
    const i = l.indexOf(':');
    if (i < 1) throw new Error('请求头「' + l.trim() + '」少了冒号');
    return [l.slice(0, i).trim(), l.slice(i + 1).trim()];
  }) });
  const show = (cls, t) => { result.hidden = false; result.className = 'result ' + cls; result.textContent = t; };
  const remove = h('button.icon', { type: 'button', title: '删除请求', 'aria-label': '删除请求', onclick: onremove }, icon('trash', 16));
  const el = h('div.box', null, h('div.line', null, method, url),
    h('div.foot', null, h('label.exp', null, '成功状态码', expect), h('div.sp'),
      h('button.btn.sm', { type: 'button', onclick: () => (more.hidden = !more.hidden) }, '请求头与内容'),
      h('button.btn.sm', { type: 'button', onclick() {
        busy(this, async () => {
          const x = await call('monitor.test', { request: read(), timeout: timeout() });
          x.error ? show('bad-t', x.error + ' · ' + x.ms + ' ms') : show('good', '成功，返回 ' + x.code + ' · ' + x.ms + ' ms');
        }).catch((e) => show('bad-t', e.message));
      } }, '试一下'), remove), more, result);
  return { el, read, remove };
}

/* ---------- 邮件 ---------- */
function mailPage() {
  const root = h('div');
  call('mail.get').then(({ mail, hasPassword }) => {
    const host = h('input', { value: mail.host, placeholder: 'smtp.example.com', spellcheck: false });
    const security = h('select', null, [['ssl', 'SSL / TLS'], ['starttls', 'STARTTLS'], ['none', '不加密']].map(([v, t]) => h('option', { value: v }, t)));
    security.value = mail.security || 'ssl';
    const port = h('input', { type: 'number', value: mail.port || 465, min: 1, max: 65535 });
    security.onchange = () => (port.value = { ssl: 465, starttls: 587, none: 25 }[security.value]);
    const user = h('input', { value: mail.username, placeholder: 'name@example.com', autocomplete: 'off', spellcheck: false });
    const pass = h('input', { type: 'password', placeholder: hasPassword ? '已保存，不改就留空' : '', autocomplete: 'new-password' });
    const from = h('input', { value: mail.from, placeholder: '留空则用账号', spellcheck: false });
    const to = chips(mail.to), err = h('span.err');
    const read = () => ({ host: host.value, port: Math.trunc(+port.value) || 0, security: security.value, username: user.value, password: pass.value, from: from.value, to: to.read() });
    const act = (label, cls, f) => h('button.btn' + cls, { onclick() { err.textContent = ''; busy(this, f).catch((e) => (err.textContent = e.message)); } }, label);
    root.replaceChildren(
      h('div.card', null, h('h2', null, '发件服务器'),
        h('div.cols.mail', null, field('SMTP 服务器', host), field('加密方式', security), field('端口', port)),
        h('div.cols.two', null, field('账号', user), field('密码', pass, '多数邮箱要填在邮箱设置里生成的授权码，不是登录密码。')),
        field('发件地址', from)),
      h('div.card', null, h('h2', null, '收件人'), to.el),
      h('div.actions', null, err, h('div', { class: 'sp' }),
        act('发送测试邮件', '', async () => { const { rejected } = await call('mail.test', { mail: read() }); rejected.length ? (err.textContent = '部分地址被拒绝：' + rejected.join('；')) : toast('测试邮件已发出'); }),
        act('保存', '.main', async () => { await call('mail.save', { mail: read() }); toast('已保存'); pass.value = ''; pass.placeholder = '已保存，不改就留空'; refresh(); })));
  }).catch((e) => toast(e.message, true));
  return [h('div.top', null, h('h1', null, '邮件通知')), state.mailError && h('div.notice', null, icon('alert'), h('span', null, '上次邮件有问题：' + state.mailError)), root];
}
function chips(list) {
  let v = [...(list || [])];
  const input = h('input', { type: 'text', inputMode: 'email', 'aria-label': '添加收件地址', placeholder: '输入邮箱后按回车', spellcheck: false });
  const el = h('div.chips', { onclick: (e) => e.target === el && input.focus() });
  const take = () => { const n = input.value.split(/[\s,，;；]+/).filter(Boolean); if (n.length) { v = [...new Set([...v, ...n])]; input.value = ''; draw(); } };
  const draw = () => {
    const f = document.activeElement === input;
    el.replaceChildren(...v.map((x) => h('span.chip', null, x, h('button', { type: 'button', 'aria-label': '移除 ' + x, onclick: () => { v = v.filter((y) => y !== x); draw(); } }, icon('close', 12, 2.4)))), input);
    if (f) input.focus();
  };
  input.onkeydown = (e) => {
    if (e.isComposing) return;
    if (['Enter', ',', '，', ';', ' '].includes(e.key)) { e.preventDefault(); take(); }
    else if (e.key === 'Backspace' && !input.value && v.length) { v.pop(); draw(); }
  };
  input.onchange = take;
  draw();
  return { el, read: () => { take(); return v; } };
}

/* ---------- 设置 ---------- */
const KEEP = [[30, '近 1 个月'], [90, '近 3 个月'], [180, '近 6 个月'], [365, '近 1 年'], [730, '近 2 年'], [0, '一直保留']];
function settingsPage() {
  const sel = h('select', { 'aria-label': '历史保留时长' }, KEEP.map(([v, t]) => h('option', { value: v }, t)));
  sel.value = state.retention;
  sel.onchange = () => {
    const days = +sel.value, old = state.retention, apply = async () => { await call('settings.save', { retention: days }); toast('已保存'); state.retention = days; refresh(); };
    if (days && (!old || days < old)) {
      sel.value = old;
      confirmBox('只保留' + KEEP.find((k) => k[0] === days)[1] + '？', '更早的检查历史会马上删掉，不能恢复。', '删除并保存', async () => { await apply(); sel.value = days; });
    } else apply().catch((e) => { sel.value = old; toast(e.message, true); });
  };
  return [h('div.top', null, h('h1', null, '设置')), h('div.card', null,
    h('div.set', null, '历史保留时长', h('div.sp'), sel),
    h('div.set', null, '历史占用空间', h('div.sp'), h('span.num', null, size(state.dbSize))),
    h('div', { id: 'ver' }, versionRows()))];
}
function drawVersion() { $('#ver')?.replaceChildren(...versionRows()); }
function versionRows() {
  const u = state.update;
  const run = (method) => async function () {
    this.disabled = true;
    try {
      await call(method);
      let n = 0;
      do { await new Promise((r) => setTimeout(r, 800)); await refresh(); } while (state?.update.busy && ++n < 900);
      if (state && !state.update.error && !state.update.latest) toast('已是最新版本');
    } catch (e) { toast(e.message, true); }
    drawVersion();
  };
  return [
    state.canUpdate && h('div.set', null, '自动更新', h('div.sp'), h('button.switch', { type: 'button', role: 'switch', 'aria-checked': String(state.autoUpdate), 'aria-label': '自动更新', async onclick() {
      await busy(this, () => call('settings.update', { auto: !state.autoUpdate })).catch((e) => toast(e.message, true)); refresh();
    } })),
    h('div.set', null, '版本', h('div.sp'), h('span.num', null, state.version),
      u.busy ? h('button.btn.sm', { disabled: true }, u.latest && state.canUpdate ? '正在更新' : '正在检查')
        : u.latest && state.canUpdate ? h('button.btn.sm.main', { onclick: run('update.install') }, '更新到 ' + u.latest)
          : h('button.btn.sm', { onclick: run('update.check') }, u.latest ? '有新版本 ' + u.latest : '检查更新')),
    u.error && h('div.notice', null, icon('alert'), h('span', null, '更新没有成功：' + u.error)),
  ].filter(Boolean);
}

/* ---------- 登录 ---------- */
function showLogin() {
  clearTimeout(timer); timer = 0; state = null; seen = ''; hist = null; closeLayer();
  const pw = h('input', { type: 'password', placeholder: '登录密码', autocomplete: 'current-password', 'aria-label': '登录密码' }), err = h('div.err'), btn = h('button.btn.main', null, '登录');
  app.replaceChildren(h('div.login', null, h('form', { onsubmit(e) {
    e.preventDefault(); err.textContent = '';
    busy(btn, async () => { await post('/api/login', { password: pw.value }); await refresh(); }).catch((x) => { err.textContent = x.message; pw.select(); });
  } }, h('img', { src: '/icon.svg', alt: '' }), h('h1', null, 'LemonLifeMonitoring'), pw, btn, err)));
  pw.focus();
}
fetch('/api/session').then((r) => r.json()).then((j) => (j.result.authenticated ? refresh() : showLogin()), () => toast('连不上服务', true));
