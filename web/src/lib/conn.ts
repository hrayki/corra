import { createSignal, type Accessor } from 'solid-js'
import type { AppCall } from '../proto/AppCall'
import type { HubToApp } from '../proto/HubToApp'
import type { Reply } from './reply'

export const SIGNED_OUT = 4401
export const HEARTBEAT_MS = 15_000
export const PROBE_TIMEOUT_MS = 5_000
export const CALL_PROBE_MS = 3_000
export const CONNECT_TIMEOUT_MS = 10_000
const STALE_CONNECT_MS = 3_000

type Nav = { userAgent: string; maxTouchPoints: number; userAgentData?: { mobile: boolean } }

export function deviceQuery(isDesktop: boolean, nav: Nav): string {
  const ua = nav.userAgent
  const mobile = nav.userAgentData?.mobile || /Android|iPhone|iPad|iPod|Mobile/.test(ua) || (/Macintosh/.test(ua) && nav.maxTouchPoints > 1)
  return `client=${isDesktop ? 'desktop' : 'web'}&mobile=${mobile ? 1 : 0}`
}

type Pending = {
  resolve: (v: unknown) => void
  reject: (e: Error) => void
  text: string
  sent: boolean
  again: boolean
  timer?: ReturnType<typeof setTimeout>
}
export type ConnState = 'connecting' | 'open' | 'closed'

export class Conn {
  private ws?: WebSocket
  private nextId = 1
  private pending = new Map<number, Pending>()
  private backoff = 400
  private queue: number[] = []
  private stopped = false
  private fails = 0
  private connectingSince = 0
  private retry?: ReturnType<typeof setTimeout>
  private heartbeat?: ReturnType<typeof setTimeout>
  private connectTimer?: ReturnType<typeof setTimeout>
  private probing?: ReturnType<typeof setTimeout>
  private unlisten?: () => void
  readonly state: Accessor<ConnState>
  private setState: (s: ConnState) => void
  private url: () => string
  private onMessage: (m: HubToApp) => void
  private onOpen: () => void
  private onRefused?: () => void
  private onState?: (s: ConnState) => void
  private onSignedOut?: () => void

  constructor(
    url: () => string,
    onMessage: (m: HubToApp) => void,
    onOpen: () => void,
    onRefused?: () => void,
    onState?: (s: ConnState) => void,
    onSignedOut?: () => void,
  ) {
    const [s, set] = createSignal<ConnState>('connecting')
    this.state = s
    this.setState = (next) => {
      if (s() === next) return
      set(next)
      this.onState?.(next)
    }
    this.url = url
    this.onMessage = onMessage
    this.onOpen = onOpen
    this.onRefused = onRefused
    this.onState = onState
    this.onSignedOut = onSignedOut
    this.listen()
    this.open()
  }

  private listen() {
    if (typeof window === 'undefined' || typeof document === 'undefined') return
    const wake = () => this.wake()
    const visible = () => {
      if (document.visibilityState === 'visible') this.wake()
    }
    window.addEventListener('online', wake)
    window.addEventListener('focus', wake)
    document.addEventListener('visibilitychange', visible)
    this.unlisten = () => {
      window.removeEventListener('online', wake)
      window.removeEventListener('focus', wake)
      document.removeEventListener('visibilitychange', visible)
    }
  }

  private open() {
    if (this.stopped) return
    clearTimeout(this.retry)
    this.retry = undefined
    this.setState('connecting')
    this.connectingSince = Date.now()
    const u = new URL(this.url(), location.href)
    const token = u.searchParams.get('token')
    u.searchParams.delete('token')
    const ws = token ? new WebSocket(u.toString(), ['corra.v1', token]) : new WebSocket(u.toString())
    this.ws = ws
    let opened = false
    this.connectTimer = setTimeout(() => this.drop(ws), CONNECT_TIMEOUT_MS)
    ws.onopen = () => {
      opened = true
      clearTimeout(this.connectTimer)
      this.backoff = 400
      this.fails = 0
      this.setState('open')
      for (const id of this.queue.splice(0)) {
        const p = this.pending.get(id)
        if (p) this.transmit(id, p)
      }
      this.beat()
      this.onOpen()
    }
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data as string) as HubToApp
      if (msg.t === 'reply') {
        const p = this.pending.get(msg.id)
        if (!p) return
        this.pending.delete(msg.id)
        clearTimeout(p.timer)
        if (msg.err) p.reject(new Error(msg.err))
        else p.resolve(msg.ok)
        return
      }
      this.onMessage(msg)
    }
    ws.onclose = (ev) => this.lost(ws, opened, ev?.code)
  }

  private lost(ws: WebSocket, opened: boolean, code?: number, now = false) {
    if (this.ws !== ws) return
    this.ws = undefined
    clearTimeout(this.connectTimer)
    clearTimeout(this.heartbeat)
    clearTimeout(this.probing)
    this.probing = undefined
    const signedOut = code === SIGNED_OUT
    if (signedOut) this.stopped = true
    this.setState('closed')
    for (const [id, p] of [...this.pending]) {
      if (!p.sent && !this.stopped) continue
      clearTimeout(p.timer)
      if (p.again && !this.stopped) {
        p.sent = false
        this.queue.push(id)
      } else {
        this.pending.delete(id)
        p.reject(new Error('Lost the connection'))
      }
    }
    this.queue.sort((a, b) => a - b)
    if (signedOut) {
      this.onSignedOut?.()
      return
    }
    if (!opened && ++this.fails === 3) this.onRefused?.()
    if (this.stopped) return
    if (now) {
      this.backoff = 400
      this.open()
      return
    }
    this.retry = setTimeout(() => this.open(), this.backoff)
    this.backoff = Math.min(this.backoff * 2, 8000)
  }

  private drop(ws: WebSocket) {
    if (this.ws !== ws) return
    const opened = ws.readyState === WebSocket.OPEN
    ws.onopen = null
    ws.onmessage = null
    ws.onclose = null
    try {
      ws.close()
    } catch {}
    this.lost(ws, opened, undefined, true)
  }

  private beat() {
    clearTimeout(this.heartbeat)
    this.heartbeat = setTimeout(() => {
      this.probe()
      this.beat()
    }, HEARTBEAT_MS)
  }

  probe() {
    const ws = this.ws
    if (!ws || ws.readyState !== WebSocket.OPEN || this.probing) return
    this.probing = setTimeout(() => this.drop(ws), PROBE_TIMEOUT_MS)
    const id = this.nextId++
    const done = () => {
      if (this.ws !== ws) return
      clearTimeout(this.probing)
      this.probing = undefined
    }
    this.pending.set(id, { resolve: done, reject: done, text: JSON.stringify({ op: 'ping', id }), sent: false, again: false })
    this.transmit(id, this.pending.get(id)!, false)
  }

  wake() {
    if (this.stopped) return
    if (!this.ws) this.open()
    else if (this.ws.readyState === WebSocket.OPEN) this.probe()
    else if (Date.now() - this.connectingSince > STALE_CONNECT_MS) this.drop(this.ws)
  }

  private transmit(id: number, p: Pending, watch = true) {
    this.ws!.send(p.text)
    p.sent = true
    if (watch)
      p.timer = setTimeout(() => {
        if (this.pending.has(id)) this.probe()
      }, CALL_PROBE_MS)
  }

  close() {
    this.stopped = true
    clearTimeout(this.retry)
    clearTimeout(this.heartbeat)
    clearTimeout(this.connectTimer)
    clearTimeout(this.probing)
    for (const p of this.pending.values()) clearTimeout(p.timer)
    this.unlisten?.()
    this.ws?.close()
  }

  call<C extends AppCall>(body: C): Promise<Reply<C>> {
    const id = this.nextId++
    const text = JSON.stringify({ ...body, id })
    const again = body.op === 'send' && !!body.client_id
    return new Promise<Reply<C>>((resolve, reject) => {
      const p: Pending = { resolve: resolve as (v: unknown) => void, reject, text, sent: false, again }
      if (this.ws?.readyState === WebSocket.OPEN) {
        this.pending.set(id, p)
        this.transmit(id, p)
      } else if (this.queue.length < 200) {
        this.pending.set(id, p)
        this.queue.push(id)
      } else reject(new Error('Not connected'))
    })
  }
}
