import { createEffect, createMemo, createSignal, onCleanup } from 'solid-js'
import { escapeCloses, type Layer } from './keymap'
import { poppedOut } from './layout'
import { href, parse, type Route } from './route'

declare class CloseWatcher {
  onclose: (() => void) | null
  destroy(): void
}

const MOST = 49
const COALESCE_MS = 60
const LOST_MS = 1000

type Entry = { trail: string[]; over: number }

const LIST = href({ kind: 'home' })
const hash = () => location.hash || LIST
const handheld = matchMedia('(max-width: 767px), (pointer: coarse)')
const phone = () => handheld.matches && !poppedOut()
const saved = (): Entry | null => (Array.isArray(history.state?.trail) ? history.state : null)

const [route, setRoute] = createSignal<Route>(parse(location.hash))
export { route }

let here = hash()
let entry: Entry = saved() ?? { trail: [], over: 0 }

function put(how: 'pushState' | 'replaceState', next: Entry, to: string) {
  entry = { trail: next.trail.slice(-MOST), over: next.over }
  here = to
  history[how](entry, '', to)
  guardBack()
}

function show(to: string) {
  if (to !== href(route())) setRoute(parse(to))
}

const open: { close: () => void }[] = []
const queue: (() => void)[] = []
let moving = false
let lost: number | undefined
let settling: number | undefined

let touched = false
let guard: CloseWatcher | undefined

function guardBack() {
  guard?.destroy()
  guard = undefined
  if (touched || !phone() || !('CloseWatcher' in window) || !(entry.trail.length || entry.over)) return
  guard = new CloseWatcher()
  guard.onclose = () => {
    guard = undefined
    history.back()
  }
}

for (const kind of ['click', 'keydown']) {
  window.addEventListener(
    kind,
    (e) => {
      if (!e.isTrusted || touched) return
      touched = true
      guardBack()
    },
    true,
  )
}

const soon = (act: () => void) => (moving ? void queue.push(act) : act())

function backBy(steps: number, then: () => void) {
  if (steps <= 0) return then()
  moving = true
  queue.unshift(then)
  lost = window.setTimeout(arrived, LOST_MS)
  history.go(-steps)
}

function arrived() {
  clearTimeout(lost)
  moving = false
  here = hash()
  entry = saved() ?? { trail: [], over: 0 }
  guardBack()
  while (!moving && queue.length) queue.shift()!()
  settle()
}

function settle() {
  clearTimeout(settling)
  if (moving) return
  while (entry.over < open.length) put('pushState', { trail: entry.trail, over: entry.over + 1 }, here)
  if (entry.over > open.length) {
    settling = window.setTimeout(() => soon(() => backBy(entry.over - open.length, () => {})), COALESCE_MS)
  }
}

window.addEventListener('popstate', () => {
  touched = false
  if (moving) return arrived()
  const was = { here, entry }
  here = hash()
  const known = saved()
  if (known) entry = known
  else put('replaceState', { trail: [...was.entry.trail, was.here], over: 0 }, here)
  while (open.length > entry.over) {
    const top = open[open.length - 1]
    top.close()
    if (open[open.length - 1] === top) break
  }
  show(here)
  guardBack()
  if (entry.over > open.length) return backBy(entry.over - open.length, () => show(here))
  settle()
})

let showing = false
const after: (() => void)[] = []

function travel(to: string, record: () => void) {
  if (showing) {
    after.push(record)
    return show(to)
  }
  showing = true
  try {
    show(to)
  } finally {
    showing = false
  }
  soon(record)
  for (const next of after.splice(0)) soon(next)
}

export function go(r: Route) {
  if (r.kind === 'home' && phone()) return goUp(r)
  const to = href(r)
  travel(to, () => {
    if (to === here) return
    const next = { trail: [...entry.trail, here], over: 0 }
    if (entry.over) backBy(entry.over - 1, () => put('replaceState', next, to))
    else put('pushState', next, to)
    settle()
  })
}

export function replaceRoute(r: Route) {
  const to = href(r)
  travel(to, () => {
    const next = { trail: entry.trail, over: 0 }
    backBy(entry.over, () => put('replaceState', next, to))
    settle()
  })
}

export function goUp(r: Route) {
  const to = href(r)
  travel(to, () => {
    const { trail, over } = entry
    if (to === here) return
    const at = trail.lastIndexOf(to)
    const below = trail.length - at
    if (at >= 0 && (phone() || below === 1)) {
      backBy(below + over, () => {
        if (here !== to) put('replaceState', { trail: trail.slice(0, at), over: 0 }, to)
      })
    } else if (r.kind === 'home' && phone()) {
      backBy(trail.length + over, () => put('replaceState', { trail: [], over: 0 }, to))
    } else replaceRoute(r)
  })
}

export function goBack() {
  goUp(entry.trail.length ? parse(entry.trail[entry.trail.length - 1]) : { kind: 'home' })
}

export function backCloses(when: () => unknown, close: () => void, always = false) {
  const shown = createMemo(() => !!when() && (always || phone()))
  createEffect(() => {
    if (!shown()) return
    const layer = { close }
    open.push(layer)
    settle()
    onCleanup(() => {
      open.splice(open.indexOf(layer), 1)
      settle()
    })
  })
}

export function closes(when: () => unknown, close: () => void, layer: Layer = 'menu') {
  escapeCloses(when, close, layer)
  backCloses(when, close, layer === 'dialog')
}

window.addEventListener('click', (e) => {
  if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
  const link = e.target instanceof Element ? e.target.closest<HTMLAnchorElement>('a[href]:not([target])') : null
  const at = link?.getAttribute('href')
  if (!link || !at?.startsWith(LIST)) return
  e.preventDefault()
  const to = parse(at)
  if (link.dataset.nav === 'back') goBack()
  else if (link.dataset.nav === 'up') goUp(to)
  else go(to)
})

if (!saved()) {
  const first = here
  const under = phone() && !['home', 'pair'].includes(route().kind)
  put('replaceState', entry, under ? LIST : first)
  if (under) put('pushState', { trail: [here], over: 0 }, first)
}
settle()
