import { Screen } from './screen.js'
import { scanOf } from './keys.js'

const { invoke, Channel } = window.__TAURI__.core
const { listen } = window.__TAURI__.event
const win = window.__TAURI__.window.getCurrentWindow()
const $ = (q, el = document) => el.querySelector(q)

/** Elements without innerHTML, as names come from other computers. */
function h(tag, props = {}, ...kids) {
  const [name, ...cls] = tag.split('.'), el = document.createElement(name || 'div')
  if (cls.length) el.className = cls.join(' ')
  for (const [k, v] of Object.entries(props)) {
    if (v === undefined || v === null || v === false) continue
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v)
    else if (k in el && k !== 'list' && typeof v !== 'string') el[k] = v
    else el.setAttribute(k, v === true ? '' : v)
  }
  el.append(...kids.flat(Infinity).filter(x => x !== null && x !== undefined && x !== false))
  return el
}
function icon(n) {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg'), u = document.createElementNS('http://www.w3.org/2000/svg', 'use')
  s.setAttribute('class', 'ic'); s.setAttribute('aria-hidden', 'true'); u.setAttribute('href', `#i-${n}`); s.append(u)
  return s
}
const ib = (n, label, onclick, more = {}) => h('button.icon', { type: 'button', title: label, 'aria-label': label, onclick, ...more }, icon(n))
const hole = () => h('span.void', { 'aria-hidden': 'true' }, h('i.void-glow'), h('i.void-disk'), h('i.void-halo'), h('i.void-core'), h('i.void-disk.front'))
function toast(text) {
  const t = h('div.toast', {}, String(text))
  $('#toasts').append(t)
  for (const x of [...$('#toasts').children].filter(x => !x.classList.contains('clip')).slice(0, -4)) x.remove()
  setTimeout(() => t.animate({ opacity: 0 }, 200).finished.then(() => t.remove()), 3200 + String(text).length * 35)
}
/** One per server, for pictures and files that go through the clipboard. */
const clips = new Map()
function clip(id, is) {
  const old = clips.get(id), name = byId(id)?.name ?? 'the server'
  const what = is.files === 1 ? is.name : is.files ? `${is.files} files` : 'the picture'
  const drop = () => { clearTimeout(old?.show); clearTimeout(old?.end); old?.el.remove(); clips.delete(id) }
  const button = (text, go) => h('button', { type: 'button', onclick: () => { answer(go); if (active()) of(active()).screen?.canvas.focus() } }, text)
  const answer = go => { void run(invoke('clip', { id, go })); clip(id, { is: 'gone' }) }
  if (is.is === 'moving') {
    let c = old
    if (!c?.moving) {
      drop()
      c = { moving: true, el: h('div.toast.clip', {}, h('span'), h('progress', { max: 1, value: 0 }), button('Stop', false)) }
      // Most are there at once and need no words.
      c.show = setTimeout(() => $('#toasts').append(c.el), 500)
      clips.set(id, c)
    }
    c.el.firstChild.textContent = `${what[0].toUpperCase()}${what.slice(1)} ${is.up ? 'to' : 'from'} ${name}, ${size(is.done)} of ${size(is.all)}`
    c.el.children[1].value = is.all ? is.done / is.all : 0
    // A last word can still come after a stop.
    clearTimeout(c.end); c.end = setTimeout(() => clip(id, { is: 'gone' }), 60000)
  } else if (is.is === 'asks') {
    drop()
    const el = h('div.toast.clip', {}, h('span', {}, `Copy ${what} ${is.up ? 'to' : 'from'} ${name}? That’s ${size(is.all)}.`), button('Copy', true), button('No', false))
    clips.set(id, { el, end: setTimeout(() => answer(false), 60000) })
    $('#toasts').append(el)
  } else {
    const shown = old?.el.isConnected
    drop()
    if (is.is === 'failed') toast(`${name}: ${is.why}`)
    else if (is.is === 'done' && (is.files || shown)) toast(`${is.files > 1 ? `${is.files} files are` : is.files ? 'The file is' : 'The picture is'} ready to paste ${is.up ? `on ${name}` : 'here'}.`)
  }
}
const run = p => p.catch(e => { toast(e); return undefined })
const size = n => { let i = 0; while (n >= 1000 && i < 4) { n /= 1024; i++ } return `${i && n < 10 ? n.toFixed(1) : Math.round(n)} ${['B', 'KB', 'MB', 'GB', 'TB'][i]}` }
const span = s => s < 3600 ? `${Math.floor(s / 60)} min` : s < 86400 ? `${Math.floor(s / 3600)} h` : `${Math.floor(s / 86400)} d`

// ---------- What we know

let servers = [], settings = {}, version = '', builtIn = false, build = 0
/** Build of a newer client, if there is one. */
let newest = null
const updating = new Set()
/** Per server: state, stats, displays, info, encoder, cursor, screen and what it was last asked for. */
const live = new Map()
let view = 'over', open = [], query = '', filesFor = null, real = false, full = false
const folded = new Set(JSON.parse(localStorage.folded ?? '[]'))
const byId = id => servers.find(s => s.id === id)
const of = id => { let l = live.get(id); if (!l) live.set(id, l = { state: { is: 'unknown' }, display: 0, wish: null }); return l }
/** Connected, as opposed to only being there. */
const online = id => of(id).state.is === 'online'
const there = id => ['ready', 'online'].includes(of(id).state.is)
const active = () => view === 'over' || view === 'grid' ? null : view

function screenOf(id) {
  const l = of(id)
  if (l.screen) return l.screen
  l.screen = new Screen({ ack: n => invoke('ack', { id, n }), needKey: () => invoke('act', { id, what: 'key' }).catch(() => {}) })
  l.screen.onfirst = () => dirty('stage')
  control(l.screen.canvas, id)
  const eye = new Channel()
  eye.onmessage = b => { if (b instanceof ArrayBuffer) l.screen.feed(b); else if (ArrayBuffer.isView(b)) l.screen.feed(b.slice().buffer); else l.screen.feed(new Uint8Array(b).buffer) }
  l.ready = invoke('look', { id, eye }).catch(() => { l.screen = null })
  return l.screen
}

// ---------- What to stream. Only what's visible, and only as good as it's needed there.

const steps = [320, 480, 640, 960, 1280, 1600, 1920, 2560, 3840, 7680]
const upTo = n => steps.find(s => s >= n) ?? 7680
const seen = new Set()
function wanted(s) {
  if (document.hidden || !online(s.id)) return null
  const dpr = devicePixelRatio, l = of(s.id)
  if (view === s.id) {
    const hold = $('.screen .hold')
    const w = upTo((hold?.clientWidth ?? 1280) * dpr), top = real ? 7680 : w
    if (s.quality === 'sharp') return { display: l.display, w: 7680, h: 7680, fps: 60, kbps: 40000 }
    if (s.quality === 'saver') return { display: l.display, w: Math.min(top, 1280), h: 1280, fps: 15, kbps: 1500 }
    return { display: l.display, w: top, h: 7680, fps: 60, kbps: 14000 }
  }
  if (view === 'grid' && open.includes(s.id)) {
    const c = $(`.cell[data-id="${s.id}"] .hold`)
    return { display: l.display, w: upTo((c?.clientWidth ?? 640) * dpr), h: 7680, fps: 15, kbps: 3000 }
  }
  if (view === 'over' && settings.previews && seen.has(s.id)) return { display: 0, w: 480, h: 480, fps: 1, kbps: 250 }
  return null
}
let wishing
function wishes(now) {
  clearTimeout(wishing)
  wishing = setTimeout(async () => {
    for (const s of servers) {
      const l = of(s.id), w = wanted(s), k = JSON.stringify(w)
      if (k === (l.wish ?? 'null')) continue
      l.wish = k
      if (w) { screenOf(s.id); await l.ready }
      invoke('wish', { id: s.id, wish: w }).catch(() => { l.wish = undefined })
    }
  }, now ? 0 : 250)
}

// ---------- Mouse and keys

let hands = [], sending = false, held = new Set()
/** One message at a time, so nothing overtakes. Movements that wait are replaced by the newest one. */
function hand(id, x) {
  const s = byId(id)
  if (!s || s.viewOnly) return
  const last = hands.at(-1)
  if (x.t === 'move' && last?.id === id && last.x.t === 'move') last.x = x; else hands.push({ id, x })
  void flush()
}
async function flush() {
  if (sending) return
  sending = true
  while (hands.length) {
    const id = hands[0].id, n = hands.findIndex(x => x.id !== id), all = hands.splice(0, Math.min(n < 0 ? hands.length : n, 500))
    await invoke('input', { id, all: all.map(a => a.x) }).catch(() => {})
  }
  sending = false
}
function control(c, id) {
  let wx = 0, wy = 0
  const at = e => { const r = c.getBoundingClientRect(), f = (v, a, b) => Math.round(Math.min(Math.max((v - a) / b, 0), 1) * 65535); return { t: 'move', x: f(e.clientX, r.left, r.width), y: f(e.clientY, r.top, r.height) } }
  const mine = () => view === id
  c.addEventListener('pointermove', e => { if (mine()) hand(id, at(e)) })
  c.addEventListener('pointerdown', e => {
    if (!mine()) return
    // Not prevented here, or the mouseup that lets the button go again would never come.
    c.focus({ preventScroll: true }); c.setPointerCapture(e.pointerId)
    hand(id, at(e)); hand(id, { t: 'button', b: e.button, down: true })
  })
  // Further buttons of a mouse come as moves, so look at the mouse events for them.
  c.addEventListener('mousedown', e => { e.preventDefault(); if (mine() && e.buttons !== 1 << [0, 2, 1, 3, 4][e.button]) hand(id, { t: 'button', b: e.button, down: true }) })
  c.addEventListener('mouseup', e => { e.preventDefault(); if (mine()) { hand(id, at(e)); hand(id, { t: 'button', b: e.button, down: false }) } })
  c.addEventListener('contextmenu', e => e.preventDefault())
  c.addEventListener('wheel', e => {
    if (!mine()) return
    e.preventDefault()
    const k = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1.2
    wx += e.deltaX * k; wy -= e.deltaY * k
    const x = Math.trunc(wx), y = Math.trunc(wy)
    if (x || y) { wx -= x; wy -= y; hand(id, { t: 'wheel', x, y }) }
  }, { passive: false })
  c.addEventListener('keydown', e => key(e, id, true))
  c.addEventListener('keyup', e => key(e, id, false))
  c.addEventListener('focus', () => run(invoke('focus', { id, keys: !byId(id)?.viewOnly })))
  c.addEventListener('blur', () => { letGo(id); run(invoke('focus', { id: view === id ? id : null, keys: false })) })
}
function letGo(id) { held.clear(); hand(id, { t: 'release' }) }
function key(e, id, down) {
  if (down && shortcut(e)) { letGo(id); return }
  e.preventDefault(); e.stopPropagation()
  const k = scanOf(e.code)
  if (!k) return
  if (down) held.add(e.code); else if (!held.delete(e.code)) return
  hand(id, { t: 'key', ...k, down })
}
/** Ours even while a server has the keyboard. AltGr counts as Ctrl+Alt on some layouts, that one stays the server's. */
function shortcut(e) {
  if (!e.ctrlKey || !e.altKey || e.getModifierState('AltGraph')) return false
  const n = /^Digit([1-9])$/.exec(e.code)
  const go = n ? () => { const id = open[n[1] - 1]; if (id) show(id) }
    : { ArrowRight: () => step(1), ArrowLeft: () => step(-1), KeyO: () => show('over'), KeyG: () => open.length > 1 && show('grid'), KeyK: jump, KeyF: () => active() && files(active()), Enter: fullscreen }[e.code]
  if (!go) return false
  e.preventDefault(); e.stopPropagation(); go()
  return true
}
function step(d) { if (!open.length) return; const i = open.indexOf(view); show(open[(i < 0 ? (d > 0 ? 0 : open.length - 1) : i + d + open.length) % open.length]) }

// ---------- Drawing

const todo = new Set()
function dirty(...what) { if (!todo.size) requestAnimationFrame(draw); what.forEach(w => todo.add(w)) }
function draw() {
  const t = new Set(todo); todo.clear()
  if (t.has('list')) drawList()
  if (t.has('tabs')) drawTabs()
  if (t.has('stage')) drawStage()
  if (t.has('live') && !t.has('stage')) refresh()
}
const all = (...x) => dirty('list', 'tabs', 'stage', ...x)
const words = { ready: 'Available', online: 'Connected', connecting: 'Connecting', offline: 'Offline', unknown: 'Not checked' }
const trouble = l => l.state.is === 'offline' && /password has changed|key doesn/.test(l.state.why ?? '')
const dot = id => { const l = of(id); return h('span.st.' + (trouble(l) ? 'trouble' : l.state.is), { title: words[l.state.is] }) }
function matching() {
  const q = query.trim().toLowerCase()
  return servers.filter(s => !q || q.split(/\s+/).every(w => `${s.name} ${s.group} ${s.addr} ${s.ident} ${s.note} ${s.os} ${of(s.id).state.is}`.toLowerCase().includes(w)))
}
function groups(list) {
  const m = new Map(), by = (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true })
  const star = list.filter(s => s.starred).sort(by)
  if (star.length) m.set('Starred', star)
  for (const s of list.filter(s => !s.starred).sort((a, b) => !a.group - !b.group || a.group.localeCompare(b.group) || by(a, b))) { const g = s.group || 'Servers'; m.set(g, [...m.get(g) ?? [], s]) }
  return m
}
function drawList() {
  const el = $('#list'), y = el.scrollTop
  el.replaceChildren(...[...groups(matching())].flatMap(([g, l]) => {
    const shut = folded.has(g) && !query
    return [
      h('button.ghost.group', { 'aria-expanded': String(!shut), onclick: () => { folded.has(g) ? folded.delete(g) : folded.add(g); localStorage.folded = JSON.stringify([...folded]); dirty('list') } }, icon('chevron-right'), h('span', {}, g), h('span', {}, `${l.filter(s => there(s.id)).length}/${l.length}`)),
      ...shut ? [] : l.map(s => h('button.ghost.srv', { 'aria-current': String(view === s.id), title: of(s.id).state.why, onclick: () => connect(s.id), oncontextmenu: e => { e.preventDefault(); serverMenu(e, s.id) } }, dot(s.id), h('span.nm', {}, s.name), online(s.id) ? h('span.ms', {}, `${of(s.id).state.ms} ms`) : h('span.ms', {}, words[of(s.id).state.is]))),
    ]
  }))
  if (servers.length && !el.children.length) el.append(h('p.hint', { style: 'padding: 14px 10px' }, 'No server matches that.'))
  el.scrollTop = y
}
function drawTabs() {
  const tab = (v, i, name, close) => h('button.tab', { role: 'tab', 'aria-selected': String(view === v), onclick: () => show(v), onauxclick: e => { if (e.button === 1 && close) shut(v) } }, i, name, close && h('span.x', { title: 'Close', onclick: e => { e.stopPropagation(); shut(v) } }, icon('x')))
  $('#tabs').replaceChildren(
    tab('over', icon('house'), 'Overview'),
    ...open.filter(byId).map(id => tab(id, dot(id), byId(id).name, true)),
    h('span.gap'),
    open.length > 1 && tab('grid', icon('layout-grid'), 'Side by side') || '',
  )
}
const watcher = new IntersectionObserver(es => { for (const e of es) e.isIntersecting ? seen.add(e.target.dataset.id) : seen.delete(e.target.dataset.id); wishes() }, { rootMargin: '80px' })

function drawStage() {
  const st = $('#stage'), top = $('.over', st)?.scrollTop ?? 0
  const had = document.activeElement?.tagName === 'CANVAS', typing = partner.contains(document.activeElement) && document.activeElement
  watcher.disconnect(); seen.clear()
  if (view === 'over') {
    st.replaceChildren(servers.length ? overview() : empty())
    if ($('.over')) $('.over').scrollTop = top
    if (typing) typing.focus({ preventScroll: true })
    st.querySelectorAll('.card').forEach(c => watcher.observe(c))
  } else if (view === 'grid') st.replaceChildren(grid())
  else {
    // The canvas stays where it is while only things around it change, otherwise it would lose the keyboard.
    const s = $('.screen', st)
    if (s?.dataset.id === view) refreshScreen(s); else st.replaceChildren(session(view))
    if (had || s?.dataset.id !== view) of(view).screen?.canvas.focus({ preventScroll: true })
  }
  drawFiles()
  refresh(); wishes()
}
/** Made once, so what's typed survives when the page is drawn anew. */
const partner = (() => {
  const err = h('p.error', { role: 'alert' }), go = h('button.main', { type: 'submit' }, 'Connect')
  const at = h('input', { name: 'at', placeholder: 'ABCDE-FGHJK', autocomplete: 'off', spellcheck: 'false', required: true }), pw = h('input', { name: 'password', type: 'password', autocomplete: 'off', spellcheck: 'false' })
  const bare = x => x.toUpperCase().replace(/[^A-Z0-9]/g, '')
  return h('form.block.partner', { onsubmit: async e => {
    e.preventDefault(); err.textContent = ''; go.disabled = true; go.textContent = 'Connecting'
    try {
      const known = servers.find(s => bare(s.ident) === bare(at.value) || s.addr && s.addr === at.value.trim())
      if (!pw.value.trim() && !known) throw 'The first time, a server needs its password.'
      const s = pw.value.trim() ? await invoke('pair', { at: at.value, code: pw.value, name: '', group: '' }) : known
      await reload(); at.value = pw.value = ''; connect(s.id)
    } catch (x) { err.textContent = String(x) }
    go.disabled = false; go.textContent = 'Connect'
  } }, h('h2', {}, 'Connect to a server'), h('div.fields', {}, h('label', {}, 'ID', at), h('label', {}, 'Password', pw), go), err,
    h('p.hint', {}, 'The server shows both in its app, “VoidConnect Server”. Either the changing password or its own one works. After that it stays in your list.'))
})()
function empty() {
  return h('div.empty', {}, h('div.nebula'), hole(), h('h2', {}, 'Nothing in orbit yet'), h('p', {}, 'Run the server setup on a server. It shows an ID and a password.'), partner)
}
function overview() {
  const list = matching(), up = servers.filter(s => there(s.id)).length
  return h('div.over', {}, partner,
    h('header.top', {}, h('h2', {}, 'Your servers'), h('span.chip', { id: 'count' }, `${up} of ${servers.length} available`), newest && h('button.main', { onclick: updateClient }, icon('download'), 'Update VoidConnect'), up > 0 && h('button.ghost', { onclick: updateAll }, icon('refresh-cw'), 'Update servers')),
    [...groups(list)].map(([g, l]) => [h('h3', {}, g), h('div.cards', {}, l.map(card))]),
    !list.length && h('p.dim', {}, 'No server matches that.'))
}
function card(s) {
  const l = of(s.id)
  return h('article.block.card', { 'data-id': s.id, tabIndex: 0, onclick: () => connect(s.id), onkeydown: e => { if (e.key === 'Enter' && e.target === e.currentTarget) connect(s.id) }, oncontextmenu: e => { e.preventDefault(); serverMenu(e, s.id) } },
    h('div.head', {}, icon('server'), h('b', { title: s.name }, s.name), ib('star', s.starred ? 'Remove the star' : 'Star', e => { e.stopPropagation(); s.starred = !s.starred; saveServer(s) }, { 'aria-pressed': String(s.starred) }), ib('more-horizontal', 'More', e => { e.stopPropagation(); serverMenu(e, s.id) })),
    h('div.view', {}, settings.previews && l.screen?.shown ? l.screen.canvas : null, h('div.why')),
    h('div.facts', {}, h('div.row.state'), h('div.row.cpu'), h('div.row.mem')))
}
function meter(row, name, v, text) {
  row.replaceChildren(h('span', { style: 'width: 52px' }, name), h('span.meter' + (v > .9 ? '.high' : ''), {}, h('i', { style: `transform: scaleX(${Math.min(Math.max(v, 0), 1)})` })), h('span', { style: 'min-width: 62px; text-align: right' }, text))
}
function wayText(l) { return `${l.state.ms} ms ${l.state.way}` }
/** Fills in what changes all the time, without building everything anew. */
function refresh() {
  const c = $('#count'); if (c) c.textContent = `${servers.filter(s => there(s.id)).length} of ${servers.length} available`
  for (const el of document.querySelectorAll('.card')) {
    const s = byId(el.dataset.id); if (!s) continue
    const l = of(s.id), on = online(s.id), pic = settings.previews && l.screen?.shown && on
    const place = $('.view', el), why = $('.why', el)
    if (pic && l.screen.canvas.parentNode !== place) place.prepend(l.screen.canvas)
    if (!pic && l.screen?.canvas.parentNode === place) l.screen.canvas.remove()
    why.hidden = pic; why.style.display = pic ? 'none' : ''
    if (!pic) why.replaceChildren(icon(l.state.is === 'offline' ? 'wifi-off' : 'monitor'), h('span', {}, on ? (settings.previews ? 'Waiting for the picture' : 'Connected') : l.state.why || { ready: 'Click to connect', connecting: 'Connecting', unknown: 'Click to connect' }[l.state.is] || 'Offline'))
    $('.state', el).replaceChildren(dot(s.id), h('span', {}, words[l.state.is]), h('span.cut', {}, on ? wayText(l) : s.addr || s.ident))
    const [cpu, mem] = [$('.cpu', el), $('.mem', el)], x = on && l.stats
    cpu.hidden = mem.hidden = !x; cpu.style.display = mem.style.display = x ? '' : 'none'
    if (x) { meter(cpu, 'CPU', x.cpu / 100, `${Math.round(x.cpu)} %`); meter(mem, 'Memory', x.memUsed / x.memTotal, `${Math.round(x.memUsed / x.memTotal * 100)} %`) }
  }
  const s = $('.screen'); if (s) refreshScreen(s)
  for (const c of document.querySelectorAll('.cell')) waiting($('.hold', c), c.dataset.id, false)
}
function waiting(hold, id, big) {
  const l = of(id), ok = online(id) && l.screen?.shown
  let w = $('.wait', hold)
  if (ok) { w?.remove(); if (l.screen.canvas.parentNode !== hold) hold.append(l.screen.canvas); return }
  const text = online(id) ? 'Waiting for the picture' : l.state.is === 'connecting' ? 'Connecting' : l.state.why || 'The server is offline.'
  if (w?.dataset.text === text) return
  w?.remove()
  hold.append(h('div.wait', { 'data-text': text }, big && hole(), big && h('h2', {}, byId(id)?.name ?? ''), h('p', {}, text), big && l.state.is === 'offline' && h('div', { style: 'display: flex; gap: 8px' }, trouble(l) && h('button.main', { onclick: () => { const s = byId(id); shut(id); ask(s.ident || s.addr) } }, 'Enter password'), h('button', { onclick: () => invoke('retry', { id }) }, icon('refresh-cw'), 'Try now'), byId(id)?.macs?.length ? h('button', { onclick: () => wake(id) }, icon('zap'), 'Wake it') : null)))
}
function session(id) {
  const c = screenOf(id).canvas, l = of(id)
  let tuck
  const bar = h('div.block.bar', { onpointerenter: () => clearTimeout(tuck), onpointerleave: () => tuckSoon(900) },
    ib('monitor', 'Display', e => displayMenu(e, id), { class: 'icon displays' }),
    ib('resolution', 'Resolution', e => resolutionMenu(e, id)),
    ib('zap', 'Picture quality', e => qualityMenu(e, id)),
    ib('scan', 'Original size', () => { real = !real; $('.screen .hold').classList.toggle('real', real); dirty('live'); wishes(); c.focus() }, { class: 'icon real' }),
    h('span.sep'),
    ib('keyboard', 'Keys and actions', e => actionMenu(e, id)),
    ib('folder', 'Files (Ctrl+Alt+F)', () => files(id)),
    ib('eye', 'Only watch', () => { const s = byId(id); s.viewOnly = !s.viewOnly; saveServer(s); c.blur(); c.focus() }, { class: 'icon only' }),
    ib('layout-grid', 'Side by side (Ctrl+Alt+G)', () => show('grid'), { class: 'icon side-by' }),
    h('span.sep'), h('span.txt'), ib('maximize', 'Full screen (Ctrl+Alt+Enter)', fullscreen, { class: 'icon fs' }), full && ib('x', 'Close', () => shut(id)))
  bar.querySelector('.fs').replaceChildren(icon(full ? 'minimize' : 'maximize'))
  const tuckSoon = ms => { clearTimeout(tuck); tuck = setTimeout(() => { if (!$('.menu')) bar.classList.add('tucked') }, ms) }
  const el = h('div.block.screen', { 'data-id': id }, h('div.hold' + (real ? '.real' : ''), {}), bar, h('div.pull', { onpointerenter: () => { bar.classList.remove('tucked'); tuckSoon(2500) } }))
  // The picture is there from the start, so it gets the keyboard at once.
  $('.hold', el).append(c)
  tuckSoon(3500)
  if (l.cursor !== undefined) cursor(id)
  refreshScreen(el)
  return el
}
function refreshScreen(el) {
  const id = el.dataset.id, l = of(id), s = byId(id)
  if (!s) return
  waiting($('.hold', el), id, true)
  $('.txt', el).textContent = online(id) ? `${wayText(l)}  ·  ${size(l.state.rate ?? 0)}/s` : words[l.state.is]
  $('.txt', el).title = l.encoder ? `Encoded by: ${l.encoder}` : ''
  $('.displays', el).hidden = (l.displays?.length ?? 1) < 2; $('.displays', el).style.display = (l.displays?.length ?? 1) < 2 ? 'none' : ''
  $('.side-by', el).style.display = open.length > 1 ? '' : 'none'
  $('.only', el).setAttribute('aria-pressed', String(!!s.viewOnly)); $('.real', el).setAttribute('aria-pressed', String(real))
}
function grid() {
  const n = open.length, cols = Math.ceil(Math.sqrt(n))
  return h('div.grid', { style: `grid-template-columns: repeat(${cols}, minmax(0, 1fr)); grid-auto-rows: minmax(0, 1fr)` }, open.map(id => {
    const c = screenOf(id).canvas; c.style.cursor = 'pointer'
    return h('div.block.cell', { 'data-id': id, onclick: () => show(id) }, h('div.head', {}, dot(id), h('b', {}, byId(id).name), ib('x', 'Close', e => { e.stopPropagation(); shut(id) })), h('div.hold', {}, c))
  }))
}
function cursor(id) {
  const l = of(id), c = l.cursor, el = l.screen?.canvas
  if (!el || view !== id) return
  if (!c) { el.style.cursor = c === null ? 'none' : 'default'; return }
  const k = document.createElement('canvas'); k.width = c.w; k.height = c.h
  k.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(c.rgba), c.w, c.h), 0, 0)
  // Browsers refuse cursors above 128 pixels.
  el.style.cursor = c.w <= 128 && c.h <= 128 ? `url(${k.toDataURL()}) ${c.x} ${c.y}, default` : 'default'
}

// ---------- Going places

async function connect(id) {
  if (open.includes(id)) return show(id)
  open.push(id)
  of(id).state = { is: 'connecting' }
  try { await invoke('connect', { id }) } catch (e) { open = open.filter(x => x !== id); of(id).state = { is: 'unknown' }; toast(e); return all() }
  show(id)
}
/** Closing the tab ends the connection. */
function leave(id) {
  const l = of(id)
  l.screen?.stop(); l.screen?.canvas.remove()
  for (const k of ['screen', 'ready', 'stats', 'cursor', 'encoder']) delete l[k]
  l.wish = null; l.display = 0; l.state = { is: 'ready' }
  if (filesFor?.id === id) filesFor = null
  void invoke('disconnect', { id }).then(present)
}
function show(v) {
  if (view === v) { if (active()) of(v).screen?.canvas.focus(); return }
  if (active()) letGo(active())
  view = v; real = false
  if (filesFor && filesFor.id !== v) filesFor = null
  if (!active() && full) fullscreen()
  if (!active()) run(invoke('focus', { id: null, keys: false }))
  closeMenu(); all()
}
function shut(id) {
  const i = open.indexOf(id)
  if (i < 0) return
  open = open.filter(x => x !== id)
  if (view === id) show(open[i] ?? open[i - 1] ?? 'over')
  else if (view === 'grid' && open.length < 2) show(open[0] ?? 'over')
  else all()
  leave(id)
}
async function fullscreen() {
  full = !full && !!active()
  document.body.classList.toggle('full', full)
  await win.setFullscreen(full)
  if (active()) { $('#stage').replaceChildren(); dirty('stage') }
}
/** Asks the relay who's there. That connects to nobody. */
let asking = false
async function present() {
  if (asking) return
  asking = true
  const all = await invoke('present').catch(() => null)
  asking = false
  let news = false
  for (const s of servers) {
    if (open.includes(s.id)) continue
    const l = of(s.id), is = !all ? 'unknown' : all.includes(s.ident) ? 'ready' : s.addr ? 'unknown' : 'offline'
    if (l.state.is !== is) { l.state = { is }; news = true }
  }
  if (news) dirty('list', 'tabs', 'live')
}
async function saveServer(s) { await run(invoke('save_server', { server: s })); all() }
const wake = id => run(invoke('wake', { id }).then(n => toast(n === 1 ? 'One neighbour sent the wake-up call.' : `${n} neighbours sent the wake-up call.`)))

// ---------- Menus

function closeMenu() { $('.menu')?.remove() }
function menu(e, items) {
  closeMenu()
  const m = h('div.block.menu', { role: 'menu' }, items.filter(Boolean).map(i => i === '-' ? h('hr') : h('button' + (i.bad ? '.bad' : ''), { role: 'menuitem', type: 'button', onclick: ev => { ev.stopPropagation(); closeMenu(); i.do(); if (!i.stay && active()) of(active()).screen?.canvas.focus() } }, icon(i.icon), i.name, i.on ? h('span.tick', {}, icon('check')) : i.key ? h('kbd', {}, i.key) : '')))
  document.body.append(m)
  const r = e.currentTarget.getBoundingClientRect?.() ?? {}, at = e.type === 'contextmenu' ? { x: e.clientX, y: e.clientY } : { x: r.left, y: r.bottom + 8 }
  m.style.left = `${Math.max(8, Math.min(at.x, innerWidth - m.offsetWidth - 8))}px`
  m.style.top = `${Math.max(8, Math.min(at.y, innerHeight - m.offsetHeight - 8))}px`
  m.querySelector('button')?.focus()
  m.addEventListener('keydown', ev => {
    const b = [...m.querySelectorAll('button')], i = b.indexOf(document.activeElement)
    if (ev.key === 'ArrowDown') b[(i + 1) % b.length].focus(); else if (ev.key === 'ArrowUp') b[(i - 1 + b.length) % b.length].focus(); else if (ev.key === 'Escape') closeMenu(); else return
    ev.preventDefault()
  })
}
addEventListener('pointerdown', e => { if (!e.target.closest?.('.menu')) closeMenu() }, true)
function serverMenu(e, id) {
  const s = byId(id), on = online(id)
  menu(e, [
    { icon: 'monitor', name: open.includes(id) ? 'Open' : 'Connect', do: () => connect(id) },
    open.includes(id) && { icon: 'x', name: 'Disconnect', stay: true, do: () => shut(id) },
    on && { icon: 'folder', name: 'Files', stay: true, do: () => { connect(id); files(id) } },
    { icon: 'star', name: s.starred ? 'Remove the star' : 'Star', do: () => { s.starred = !s.starred; saveServer(s) } },
    '-',
    !on && open.includes(id) && { icon: 'refresh-cw', name: 'Try now', do: () => invoke('retry', { id }) },
    !there(id) && s.macs.length && { icon: 'zap', name: 'Wake it', do: () => wake(id) },
    on && { icon: 'lock', name: 'Lock', do: () => act(id, 'lock') },
    on && { icon: 'power', name: 'Restart', bad: true, stay: true, do: () => restart(id) },
    there(id) && { icon: 'download', name: updating.has(id) ? 'Updating' : 'Update', do: () => updateServer(id) },
    { icon: 'copy', name: 'Copy the ID', do: () => run(invoke('copy', { text: s.ident }).then(() => toast('The ID is in the clipboard.'))) },
    { icon: 'pencil', name: 'Edit', stay: true, do: () => editServer(s) },
  ])
}
const act = (id, what) => run(invoke('act', { id, what }))
/** Presses keys together, like the menu entry says. */
function press(id, ...codes) { for (const c of codes) hand(id, { t: 'key', ...scanOf(c), down: true }); for (const c of codes.reverse()) hand(id, { t: 'key', ...scanOf(c), down: false }) }
function actionMenu(e, id) {
  menu(e, [
    { icon: 'lock', name: 'Ctrl+Alt+Del', do: () => act(id, 'cad') },
    { icon: 'layout-grid', name: 'Windows key', do: () => press(id, 'MetaLeft') },
    { icon: 'search', name: 'Task manager', do: () => press(id, 'ControlLeft', 'ShiftLeft', 'Escape') },
    { icon: 'terminal', name: 'Run', do: () => press(id, 'MetaLeft', 'KeyR') },
    '-',
    { icon: 'clipboard', name: 'Type the clipboard', do: () => act(id, 'type') },
    '-',
    { icon: 'lock', name: 'Lock', do: () => act(id, 'lock') },
    { icon: 'power', name: 'Restart', bad: true, stay: true, do: () => restart(id) },
  ])
}
function displayMenu(e, id) {
  const l = of(id)
  menu(e, (l.displays ?? []).map((d, i) => ({ icon: 'monitor', name: `Display ${i + 1}  ${d.w} × ${d.h}`, on: l.display === i, do: () => { l.display = i; wishes(true) } })))
}
/** Of the server's display itself. The picture here follows as soon as the server shows it. */
async function resolutionMenu(e, id) {
  // The event forgets its button while we wait.
  const at = { type: 'click', currentTarget: e.currentTarget }, l = of(id), display = l.display, all = await run(invoke('modes', { id, display }))
  if (!all || view !== id) return
  const d = l.displays?.[display], hold = $('.screen .hold'), W = hold.clientWidth * devicePixelRatio, H = hold.clientHeight * devicePixelRatio
  const off = ([w, h]) => Math.abs(Math.log(w / W)) + Math.abs(Math.log(h / H))
  const best = all.reduce((a, b) => off(b) < off(a) ? b : a), set = ([w, h]) => () => run(invoke('resize', { id, display, w, h }))
  menu(at, [
    { icon: 'maximize', name: `Fits this window  ${best[0]} × ${best[1]}`, do: set(best) },
    { icon: 'monitor', name: 'Back to the server’s own', do: set([0, 0]) }, '-',
    ...all.map(m => ({ icon: 'resolution', name: `${m[0]} × ${m[1]}`, on: d?.w === m[0] && d?.h === m[1], do: set(m) })),
  ])
}
function qualityMenu(e, id) {
  const s = byId(id), q = (v, name, i) => ({ icon: i, name, on: (s.quality || 'auto') === v, do: () => { s.quality = v; saveServer(s); wishes(true) } })
  menu(e, [q('auto', 'Automatic', 'check'), q('sharp', 'Sharp and smooth', 'monitor'), q('saver', 'Slow connection', 'wifi-off')])
}

// ---------- Updates

/** True if it got a new one. It restarts by itself, with the same ID and passwords. */
async function updateServer(id, quiet) {
  if (updating.has(id)) return false
  const name = byId(id).name
  updating.add(id)
  if (!quiet) toast(`${name} looks for an update.`)
  try {
    const b = await invoke('update_server', { id })
    if (b) { toast(`${name} is updated and restarts. It’s back in a few seconds.`); setTimeout(() => invoke('retry', { id }), 6000) } else if (!quiet) toast(`${name} has the newest version.`)
    return !!b
  } catch (e) { toast(`${name}: ${e}`); return false } finally { updating.delete(id) }
}
function updateAll() {
  const all = servers.filter(s => there(s.id))
  confirm('Update all available servers?', `${all.length === 1 ? 'One server is' : `${all.length} servers are`} available. Those with a new version restart VoidConnect, which ends connections to them for a few seconds.`, 'Update', () => {
    void (async () => {
      const left = [...all]; let n = 0
      // A few at a time. The relay may be one of them, so whoever fails gets a second try by hand.
      await Promise.all([1, 2, 3, 4].map(async () => { while (left.length) if (await updateServer(left.shift().id, true)) n++ }))
      toast(n ? `${n === 1 ? 'One server was' : `${n} servers were`} updated.` : 'No server needed an update.')
    })()
  })
}
async function updateClient() { toast('VoidConnect closes for a moment and comes back updated.'); await run(invoke('update_client')) }
/** By itself only when that disturbs nobody: right after the start or in the background, and without a connection. */
async function lookForUpdate() {
  if (!build) return
  newest = await invoke('newest').catch(() => null)
  if (!newest) return
  const busy = open.length || updating.size || $('dialog') || [...partner.querySelectorAll('input')].some(i => i.value)
  if (!busy && (performance.now() < 20000 || document.hidden)) return updateClient()
  if (view === 'over') dirty('stage')
}

// ---------- Dialogs

function dialog(cls, ...kids) {
  const back = active() && of(active()).screen?.canvas
  const d = h('dialog.block' + cls, { onclose: () => { d.remove(); if (back?.isConnected) back.focus() }, onpointerdown: e => { if (e.target === d) { const r = d.getBoundingClientRect(); if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) d.close() } } }, ...kids)
  document.body.append(d); d.showModal()
  return d
}
/** A form whose main button waits, and which shows in one sentence what went wrong. */
function form(title, body, button, save, left) {
  const err = h('p.error', { role: 'alert' }), go = h('button.main', { type: 'submit' }, button)
  const f = h('form', { onsubmit: async e => {
    e.preventDefault(); err.textContent = ''; go.disabled = true
    try { if (await save(f) !== false) d.close() } catch (x) { err.textContent = String(x) }
    go.disabled = false
  } }, h('h2', {}, title), body, err, h('div.end', {}, left && h('span.left', {}, left(() => d.close())), h('button.ghost', { type: 'button', onclick: () => d.close() }, 'Cancel'), go))
  const d = dialog('', f)
  return { d, f, go, err }
}
const field = (name, label, value = '', more = {}, hint) => h('label', {}, label, h('input', { name, value, autocomplete: 'off', spellcheck: 'false', ...more }), hint && h('span.hint', {}, hint))
const groupList = () => h('datalist', { id: 'groups' }, [...new Set(servers.map(s => s.group).filter(Boolean))].map(g => h('option', { value: g })))

function editServer(s) {
  form('Edit server', [field('name', 'Name', s.name, { required: true }), h('label', {}, 'Group', h('input', { name: 'group', value: s.group, list: 'groups', autocomplete: 'off' }), groupList()), field('addr', 'Address', s.addr, { placeholder: 'Only through the relay' }, 'If it has a public address, it’s tried before the relay.'), h('label', {}, 'Note', h('textarea', { name: 'note' }, s.note)), h('p.hint', {}, `ID ${s.ident}`)],
    'Save', async f => { const e = f.elements; await invoke('save_server', { server: { ...s, name: e.name.value.trim(), group: e.group.value.trim(), addr: e.addr.value.trim(), note: e.note.value } }); await reload() },
    close => h('button.ghost.bad', { type: 'button', onclick: () => { close(); confirm('Remove this server?', `${s.name} disappears from the list. To add it again you need its password.`, 'Remove', async () => { shut(s.id); await invoke('remove_server', { id: s.id }); live.delete(s.id); await reload() }) } }, 'Remove'))
}
function confirm(title, text, button, go) { const { go: b } = form(title, h('p.dim', {}, text), button, go); b.classList.remove('main'); b.classList.add('bad') }
const restart = id => confirm('Restart this server?', `${byId(id).name} restarts now. Unsaved work on it is lost.`, 'Restart', () => invoke('act', { id, what: 'restart' }))
function openSettings() {
  const sw = (name, label, hint) => h('label.row', {}, h('span', {}, label, h('span.hint', {}, hint)), h('input', { type: 'checkbox', name, checked: settings[name] }))
  let theme = settings.theme
  const seg = h('div.seg', {}, [['dark', 'Dark'], ['light', 'Light'], ['system', 'Like Windows']].map(([v, t]) => h('button', { type: 'button', 'aria-pressed': String(theme === v), onclick: e => { theme = v; [...seg.children].forEach(b => b.setAttribute('aria-pressed', String(b === e.currentTarget))); look(v) } }, t)))
  const { d } = form('Settings', [
    h('div.two', {}, field('relay', 'Relay', settings.relay, { placeholder: builtIn ? 'Built in' : 'relay.example.com' }), field('relayKey', 'Relay key', settings.relayKey, { type: 'password', placeholder: builtIn ? 'Built in' : '' })),
    h('p.hint', {}, 'The relay helps to find servers in other networks. It never sees what’s on the screen.'),
    field('device', 'Name of this device', settings.device, { required: true, maxLength: 60 }), seg,
    sw('previews', 'Live previews', 'Small pictures of connected servers in the overview'), sw('clipboard', 'Shared clipboard', 'Text, pictures and files, only with the server in front'), sw('systemKeys', 'Pass on Windows keys', 'Alt+Tab and the Windows key go to the server'),
    h('p.hint', {}, `VoidConnect ${version}`),
  ], 'Save', async f => { const e = f.elements; await invoke('save_settings', { settings: { relay: e.relay.value.trim(), relayKey: e.relayKey.value.trim(), device: e.device.value.trim(), theme, previews: e.previews.checked, clipboard: e.clipboard.checked, systemKeys: e.systemKeys.checked } }); await reload() })
  d.addEventListener('close', () => look(settings.theme))
}
function jump() {
  if ($('dialog')) return
  const hits = h('div.hits'), inp = h('input', { placeholder: 'Go to a server', 'aria-label': 'Go to a server', spellcheck: 'false' })
  let at = 0, l = []
  const fill = () => {
    const w = inp.value.toLowerCase().split(/\s+/).filter(Boolean)
    l = servers.filter(s => w.every(x => `${s.name} ${s.group} ${s.note} ${s.addr}`.toLowerCase().includes(x))).sort((a, b) => open.includes(b.id) - open.includes(a.id) || there(b.id) - there(a.id) || a.name.localeCompare(b.name)).slice(0, 30)
    at = Math.min(at, Math.max(l.length - 1, 0))
    hits.replaceChildren(...l.length ? l.map((s, i) => h('button.srv' + (i === at ? '.on' : ''), { type: 'button', onclick: () => pick(i) }, dot(s.id), h('span.nm', {}, s.name), h('span.ms', {}, s.group))) : [h('p.hint', { style: 'padding: 10px' }, 'No server matches that.')])
    hits.children[at]?.scrollIntoView?.({ block: 'nearest' })
  }
  const pick = i => { if (l[i]) { d.close(); connect(l[i].id) } }
  inp.addEventListener('input', () => { at = 0; fill() })
  const d = dialog('.jump', inp, hits)
  d.addEventListener('keydown', e => { if (e.key === 'ArrowDown') at = (at + 1) % Math.max(l.length, 1); else if (e.key === 'ArrowUp') at = (at - 1 + l.length) % Math.max(l.length, 1); else if (e.key === 'Enter') { e.preventDefault(); return pick(at) } else return; e.preventDefault(); fill() })
  fill(); inp.focus()
}

// ---------- Files

const moves = new Map()
let moveNr = 1
async function files(id, path) {
  if (filesFor?.id === id && path === undefined) { filesFor = null; drawFiles(); of(id).screen?.canvas.focus(); return }
  filesFor = filesFor?.id === id ? filesFor : { id, path: '~', entries: null }
  drawFiles()
  try { const r = (await invoke('list', { id, path: path ?? '~' })).Listing; if (filesFor?.id === id) Object.assign(filesFor, { ...r, error: null }) } catch (e) { if (filesFor) { filesFor.entries ??= []; toast(e); if (!filesFor.entries.length) filesFor.error = String(e) } }
  drawFiles()
}
function drawFiles() {
  const old = $('.panel'), host = $('.screen')
  if (!filesFor || !host || host.dataset.id !== filesFor.id) { old?.remove(); return }
  const f = filesFor, y = old?.dataset.path === f.path ? $('.files', old).scrollTop : 0
  const p = h('aside.block.panel', { 'data-path': f.path, style: old ? 'animation: none' : undefined },
    h('header', {}, h('h2', {}, 'Files'), ib('refresh-cw', 'Load again', () => files(f.id, f.path)), ib('x', 'Close', () => files(f.id))),
    h('div.path', {}, ib('arrow-up', 'Up', () => files(f.id, f.parent), { disabled: f.parent === null || f.parent === undefined }), ib('house', 'Home', () => files(f.id, '~')),
      h('input', { value: f.path === '~' ? '' : f.path || 'Drives', 'aria-label': 'Folder', spellcheck: 'false', onkeydown: e => { if (e.key === 'Enter') files(f.id, e.target.value) } })),
    h('div.files', {}, !f.entries ? h('p.hint', { style: 'padding: 10px' }, 'Loading') : f.error ? h('p.hint', { style: 'padding: 10px' }, f.error) : f.entries.length ? f.entries.map(e => h('button.file' + (e.dir ? '.dir' : ''), { type: 'button', title: e.dir ? 'Open' : 'Download', onclick: () => e.dir ? files(f.id, e.path) : download(f.id, e) }, icon(e.dir ? 'folder' : 'file'), h('span.cut', {}, e.name), h('span.size', {}, e.dir ? '' : size(e.size)))) : h('p.hint', { style: 'padding: 10px' }, 'This folder is empty.')),
    h('div.moves'),
    h('footer', {}, h('button.main', { type: 'button', disabled: !f.path || f.path === '~', onclick: async () => upload(f.id, await invoke('choose_files')) }, icon('upload'), 'Upload here')))
  old ? old.replaceWith(p) : host.append(p)
  $('.files', p).scrollTop = y
  drawMoves()
}
function drawMoves() {
  $('.moves')?.replaceChildren(...[...moves.values()].filter(m => m.id === filesFor?.id).map(m => h('div.move', {}, h('div', {}, h('span.cut', {}, m.name), h('span.dim', {}, m.all ? `${Math.floor(m.done / m.all * 100)} %` : '')), h('span.meter', {}, h('i', { style: `transform: scaleX(${m.all ? m.done / m.all : 0})` })))))
}
async function move(id, name, go) {
  const t = moveNr++
  moves.set(t, { id, name, done: 0, all: 0 }); drawMoves()
  try { return await go(t) } catch (e) { toast(`${name}: ${e}`) } finally { moves.delete(t); drawMoves() }
}
async function download(id, e) { if (await move(id, e.name, t => invoke('download', { id, path: e.path, t }))) toast(`${e.name} is in your downloads.`) }
async function upload(id, paths) {
  const dir = filesFor?.id === id && filesFor.path && filesFor.path !== '~' ? filesFor.path : '~\\Downloads'
  let n = 0
  for (const from of paths ?? []) if (await move(id, from.split(/[\\/]/).pop(), t => invoke('upload', { id, from, dir, t }))) n++
  if (n) { toast(dir.startsWith('~') ? 'It’s in the downloads folder of the server.' : n === 1 ? 'One file is uploaded.' : `${n} files are uploaded.`); if (filesFor?.id === id) void files(id, filesFor.path) }
}

// ---------- Start

const look = t => { document.documentElement.dataset.theme = t === 'system' ? (matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark') : t }
async function reload() {
  const d = await invoke('load')
  servers = d.servers; settings = d.settings; version = d.version; builtIn = d.builtIn; build = d.build
  for (const [id, said] of Object.entries(d.said)) Object.assign(of(id), said)
  open = open.filter(byId)
  look(settings.theme); all(); void present()
}
listen('vc', ({ payload: { id, kind, is } }) => {
  if (kind === 'transfer') { const m = moves.get(is.t); if (m) { Object.assign(m, is); drawMoves() } return }
  if (kind === 'clip') { clip(id, is); return }
  // A last word from a connection that was just closed.
  if (!open.includes(id)) return
  const l = of(id)
  if (kind === 'notice') { toast(`${byId(id)?.name}: ${is}`); return }
  const was = l.state.is
  l[kind] = is
  if (kind === 'state' && was !== is.is) {
    // The next stream starts anew over there, so ours has to as well.
    if (is.is !== 'online') { l.wish = null; if (l.screen) { l.screen.stop(); l.screen.shown = 0 } }
    dirty('list', 'tabs', 'live'); wishes()
  } else if (kind === 'state') dirty('list', 'live')
  else if (kind === 'cursor') cursor(id)
  else dirty('live')
})
listen('tauri://drag-enter', () => $('.panel')?.classList.add('over-drop'))
listen('tauri://drag-leave', () => $('.panel')?.classList.remove('over-drop'))
listen('tauri://drag-drop', ({ payload }) => { $('.panel')?.classList.remove('over-drop'); if (active() && online(active())) void upload(active(), payload.paths) })
/** Goes to the form, with the ID filled in if it's known. */
function ask(at = '') {
  if (at) $('[name=at]', partner).value = at
  show('over')
  requestAnimationFrame(() => requestAnimationFrame(() => { $('.over')?.scrollTo(0, 0); $(at ? '[name=password]' : '[name=at]', partner).focus() }))
}
$('#add').onclick = () => ask()
$('#open-settings').onclick = openSettings
$('#find').oninput = e => { query = e.target.value; dirty('list'); if (view === 'over') dirty('stage') }
addEventListener('keydown', e => {
  if (shortcut(e)) return
  if (e.ctrlKey && !e.altKey && e.code === 'KeyK') { e.preventDefault(); jump() }
  else if (/^F\d+$/.test(e.key) || e.ctrlKey && ['KeyR', 'KeyP', 'KeyF', 'KeyG', 'KeyJ', 'KeyU'].includes(e.code)) { e.preventDefault(); if (e.code === 'KeyF') $('#find').focus() }
})
addEventListener('contextmenu', e => { if (!e.target.closest?.('input, textarea, code')) e.preventDefault() })
addEventListener('blur', () => { if (active()) letGo(active()) })
addEventListener('online', () => { void invoke('retry', { id: null }); void present() })
setInterval(() => { if (!document.hidden) void present() }, 10000)
addEventListener('resize', () => wishes())
const rest = () => { document.documentElement.toggleAttribute('data-rest', document.hidden || !document.hasFocus()) }
for (const e of ['focus', 'blur']) addEventListener(e, rest)
document.addEventListener('visibilitychange', () => { rest(); wishes(); if (!document.hidden) void present() })
matchMedia('(prefers-color-scheme: light)').addEventListener('change', () => look(settings.theme))
let dots
addEventListener('pointermove', e => { if (!dots && !active()) dots = requestAnimationFrame(() => { dots = 0; const c = $('.canvas i'); c.style.setProperty('--mx', `${e.clientX}px`); c.style.setProperty('--my', `${e.clientY}px`) }) }, { passive: true })
await reload()
invoke('ready')
void lookForUpdate()
setInterval(lookForUpdate, 3600000)
