import { createEffect, createRoot } from 'solid-js'
import { desktop } from './bridge'
import { prefs } from './prefs'
import { call } from './transport'
import { listenNotices } from './connect'
import { hubConnected } from './state'
import { href, parse } from './route'
import { go, route } from './nav'

const focused = () => document.visibilityState === 'visible' && document.hasFocus()
let reported: boolean | null = null

export function reportPresence(force = false) {
  if (!hubConnected()) {
    reported = null
    return
  }
  const f = focused()
  if (!force && f === reported) return
  reported = f
  call({ op: 'presence', focused: f }).catch(() => {
    reported = null
  })
}

async function clearRead() {
  const at = route()
  if (at.kind !== 'thread' || !canServiceWorker() || document.visibilityState !== 'visible') return
  const reg = await navigator.serviceWorker.getRegistration()
  for (const n of (await reg?.getNotifications?.({ tag: at.id })) ?? []) n.close()
}

const lookedAt = () => {
  reportPresence()
  void clearRead().catch((e) => console.warn("couldn't clear a read thread's notification", e))
}

window.addEventListener('focus', lookedAt)
window.addEventListener('blur', () => reportPresence())
document.addEventListener('visibilitychange', lookedAt)
setInterval(() => reportPresence(focused()), 60_000)
createRoot(() =>
  createEffect(() => {
    if (!hubConnected()) return
    reported = null
    reportPresence()
    void refreshPush().catch(() => {})
  }),
)

export type PushState = 'unsupported' | 'blocked' | 'off' | 'on' | 'open' | 'desktop'

export type Notice = { kind: string; thread?: string; title?: string; body?: string; resets_at?: number | null }

let pushing = false

const canNotify = () => 'Notification' in window && window.isSecureContext
const canServiceWorker = () =>
  !desktop() && 'serviceWorker' in navigator && (location.protocol === 'https:' || location.protocol === 'http:')

export const pushSupported = () => canServiceWorker() && 'PushManager' in window && canNotify()

const isBrave = () => 'brave' in navigator

export function openOnlyReason() {
  if (!pushSupported()) return "This browser can't receive push, so they show only while Corra is open in a tab."
  if (isBrave())
    return 'Brave keeps its push service off, so they show only while Corra is open in a tab. To get them with Corra closed, turn on “Use Google services for push messaging” in brave://settings/privacy and relaunch Brave.'
  return "This browser's push service didn't answer, so they show only while Corra is open in a tab."
}

function keyBytes(b64url: string) {
  const s = atob(b64url.replace(/-/g, '+').replace(/_/g, '/'))
  return Uint8Array.from(s, (c) => c.charCodeAt(0))
}

function sameKey(sub: PushSubscription, key: Uint8Array) {
  const have = sub.options.applicationServerKey
  if (!have) return false
  const a = new Uint8Array(have)
  return a.length === key.length && a.every((v, i) => v === key[i])
}

function within<T>(p: Promise<T>, ms: number) {
  return Promise.race([p, new Promise<never>((_, no) => setTimeout(() => no(new Error("the browser's push service didn't answer")), ms))])
}

async function register(key: string) {
  const reg = await navigator.serviceWorker.register('/sw.js')
  await navigator.serviceWorker.ready
  const want = keyBytes(key)
  let sub = await reg.pushManager.getSubscription()
  if (sub && !sameKey(sub, want)) {
    await sub.unsubscribe()
    sub = null
  }
  sub ??= await within(reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: want }), 15_000)
  const j = sub.toJSON()
  await call({ op: 'push_subscribe', endpoint: j.endpoint!, p256dh: j.keys!.p256dh, auth: j.keys!.auth })
  pushing = true
}

export async function pushState(): Promise<PushState> {
  if (desktop()) return 'desktop'
  if (!canNotify()) return 'unsupported'
  if (Notification.permission === 'denied') return 'blocked'
  if (Notification.permission !== 'granted') return 'off'
  if (pushSupported()) {
    const { on } = await call({ op: 'push_key' })
    const reg = await navigator.serviceWorker.getRegistration()
    const sub = await reg?.pushManager.getSubscription()
    pushing = !!(on && sub)
    if (pushing) return 'on'
  }
  return prefs.notifyOpen.get() ? 'open' : 'off'
}

export async function turnOn() {
  if (desktop()) return
  if ((await Notification.requestPermission()) !== 'granted') throw new Error('The browser said no to notifications.')
  prefs.notifyOpen.set(true)
  if (!canServiceWorker()) return
  await navigator.serviceWorker.register('/sw.js').catch(() => {})
  if (!pushSupported()) return
  try {
    const { key } = await call({ op: 'push_key' })
    await register(key)
  } catch {
    pushing = false
  }
}

export async function turnOff() {
  if (desktop()) return
  prefs.notifyOpen.clear()
  pushing = false
  const reg = canServiceWorker() ? await navigator.serviceWorker.getRegistration() : undefined
  const sub = await reg?.pushManager?.getSubscription()
  await sub?.unsubscribe()
  await call({ op: 'push_unsubscribe' })
}

export async function refreshPush() {
  if (!pushSupported() || Notification.permission !== 'granted') return
  const reg = await navigator.serviceWorker.getRegistration()
  if (!(await reg?.pushManager.getSubscription()) && !prefs.notifyOpen.get()) return
  const { key } = await call({ op: 'push_key' })
  await register(key)
}

function resetTime(ms: number) {
  const d = new Date(ms)
  const time = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
  return new Date().toDateString() === d.toDateString() ? time : `${d.toLocaleDateString([], { weekday: 'short' })} ${time}`
}

function firstToShow(key: string) {
  const mine = () => {
    const now = Date.now()
    const last = prefs.lastNotice.get()
    if (last && last[0] === key && now - last[1] < 10_000) return false
    prefs.lastNotice.set([key, now])
    return true
  }
  return navigator.locks ? navigator.locks.request('corra:notify', mine) : Promise.resolve(mine())
}

export async function showNotice(n: Notice) {
  const d = desktop()
  if (d) {
    const thread = n.thread && n.kind !== 'test' ? n.thread : ''
    const title = n.title || 'Corra'
    const body = n.resets_at ? `${n.body ?? ''}. Continues at ${resetTime(n.resets_at)}.` : (n.body ?? '')
    const kind = n.kind === 'failed' ? 'error' : n.kind === 'needs' ? 'waiting' : 'done'
    await d.windows.notify({ threadId: thread, title, body, kind })
    return
  }
  if (!canNotify() || Notification.permission !== 'granted' || pushing || !prefs.notifyOpen.get()) return
  if (n.kind !== 'test' && focused()) return
  if (!(await firstToShow(JSON.stringify([n.kind, n.thread, n.title, n.body])))) return
  const thread = n.thread && n.kind !== 'test' ? n.thread : null
  const hash = href(thread ? { kind: 'thread', id: thread } : { kind: 'home' })
  const title = n.title || 'Corra'
  const opts = {
    body: n.resets_at ? `${n.body ?? ''}. Continues at ${resetTime(n.resets_at)}.` : (n.body ?? ''),
    tag: thread ?? 'corra',
    icon: '/icon.png',
    data: { hash },
  }
  const reg = canServiceWorker() ? await navigator.serviceWorker.getRegistration() : undefined
  if (reg) return reg.showNotification(title, opts)
  const shown = new Notification(title, opts)
  shown.onclick = () => {
    window.focus()
    go(parse(hash))
    shown.close()
  }
}

listenNotices((n) => void showNotice(n as Notice).catch(() => {}))

if (canServiceWorker()) {
  navigator.serviceWorker.addEventListener('message', (e) => {
    const open = (e.data as { open?: string } | null)?.open
    if (open) go(parse(open))
  })
}

createRoot(() => createEffect(lookedAt))
