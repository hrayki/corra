import { createSignal, type Accessor } from 'solid-js'
import type { AppCall } from '../proto/AppCall'
import type { HubToApp } from '../proto/HubToApp'
import type { Reply } from './reply'

export const SIGNED_OUT = 4401
export const HEARTBEAT_MS = 15_000
export const PROBE_TIMEOUT_MS = 5_000
export const WAKE_PROBE_TIMEOUT_MS = 1_200
export const WAKE_PROBE_MAX_MS = 10_000
export const CALL_PROBE_MS = 3_000
export const CONNECT_TIMEOUT_MS = 10_000
const STALE_CONNECT_MS = 3_000
const QUICK_REOPEN_GRACE_MS = 2_000

type Nav = { userAgent: string; maxTouchPoints: number; userAgentData?: { mobile: boolean } }

export function newUuidV7(now = Date.now()): string {
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  let ms = Math.floor(now)
  for (let i = 5; i >= 0; i--) {
    bytes[i] = ms & 0xff
    ms = Math.floor(ms / 256)
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x70
  bytes[8] = (bytes[8] & 0x3f) | 0x80
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

export function supportsDeflate(): boolean {
  return typeof DecompressionStream === 'function' && typeof Response === 'function'
}

export function deviceQuery(isDesktop: boolean, nav: Nav): string {
  const ua = nav.userAgent
  const mobile = nav.userAgentData?.mobile || /Android|iPhone|iPad|iPod|Mobile/.test(ua) || (/Macintosh/.test(ua) && nav.maxTouchPoints > 1)
  return `client=${isDesktop ? 'desktop' : 'web'}&mobile=${mobile ? 1 : 0}`
}

async function inflate(buf: ArrayBuffer): Promise<string> {
  const stream = new Response(buf).body!.pipeThrough(new DecompressionStream('deflate'))
  return new Response(stream).text()
}

export class Withdrawn extends Error {
  readonly edit: boolean
  constructor(edit: boolean) {
    super('Taken back')
    this.edit = edit
  }
}

export type Unanswered = {
  body: AppCall
  tried: boolean
  resolve: (v: unknown) => void
  reject: (e: Error) => void
}

type Pending = {
  body?: AppCall
  resolve: (v: unknown) => void
  reject: (e: Error) => void
  text: string
  sent: boolean
  tried: boolean
  again: boolean
  timer?: ReturnType<typeof setTimeout>
}
export type ConnState = 'connecting' | 'open' | 'closed'

const OPEN = 1

const repeats = (body: AppCall) => !!messageId(body) || (body.op === 'interrupt' && !!body.stop) || body.op === 'took_back'

const messageId = (body?: AppCall) =>
  body?.op === 'send' || body?.op === 'create_thread' || body?.op === 'create_manager' ? body.client_id : undefined

export interface ConnSocket {
  readonly readyState: number
  send(data: string): void
  close(): void
  onopen: ((ev?: unknown) => void) | null
  onmessage: ((ev: { data: string | ArrayBuffer }) => void) | null
  onclose: ((ev?: { code?: number }) => void) | null
}

class BrowserSocket implements ConnSocket {
  onopen: ((ev?: unknown) => void) | null = null
  onmessage: ((ev: { data: string | ArrayBuffer }) => void) | null = null
  onclose: ((ev?: { code?: number }) => void) | null = null
  private raw: WebSocket

  constructor(raw: WebSocket) {
    this.raw = raw
    raw.onopen = () => this.onopen?.()
    raw.onmessage = (ev) => {
      if (typeof ev.data === 'string' || ev.data instanceof ArrayBuffer) this.onmessage?.({ data: ev.data })
    }
    raw.onclose = (ev) => this.onclose?.({ code: ev.code })
  }

  get readyState() {
    return this.raw.readyState
  }

  send(data: string) {
    this.raw.send(data)
  }

  close() {
    this.raw.close()
  }
}

export class Conn {
  private ws?: ConnSocket
  private nextId = 1
  private pending = new Map<number, Pending>()
  private backoff = 400
  private queue: number[] = []
  private stopped = false
  private fails = 0
  private hadOpen = false
  private quickUsed = false
  private quickTimer?: ReturnType<typeof setTimeout>
  private connectingSince = 0
  private rttMs = 0
  private lastRttMs = 0
  private rxSeq = 0
  private wasHidden = false
  private retry?: ReturnType<typeof setTimeout>
  private heartbeat?: ReturnType<typeof setTimeout>
  private connectTimer?: ReturnType<typeof setTimeout>
  private probing?: ReturnType<typeof setTimeout>
  private rxQueue: Array<string | ArrayBuffer> = []
  private rxDraining = false
  private unlisten?: () => void
  readonly state: Accessor<ConnState>
  private setState: (s: ConnState) => void
  private unsent: Accessor<number>
  private setUnsent: (v: number | ((n: number) => number)) => void
  readonly waiting: Accessor<string[]>
  private setWaiting: (v: (ids: string[]) => string[]) => void
  private url: () => string
  private onMessage: (m: HubToApp) => void
  private onOpen: () => void
  private onRefused?: () => void
  private onState?: (s: ConnState) => void
  private onSignedOut?: () => void
  private factory: () => ConnSocket

  constructor(
    url: () => string,
    onMessage: (m: HubToApp) => void,
    onOpen: () => void,
    onRefused?: () => void,
    onState?: (s: ConnState) => void,
    onSignedOut?: () => void,
    factory?: () => ConnSocket,
  ) {
    const [s, set] = createSignal<ConnState>('connecting')
    const [unsent, setUnsent] = createSignal(0)
    const [waiting, setWaiting] = createSignal<string[]>([])
    this.state = s
    this.unsent = unsent
    this.setUnsent = setUnsent
    this.waiting = waiting
    this.setWaiting = setWaiting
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
    this.factory = factory ?? (() => this.hubSocket())
    this.listen()
    this.open()
  }

  private hubSocket(): ConnSocket {
    const u = new URL(this.url(), location.href)
    const token = u.searchParams.get('token')
    u.searchParams.delete('token')
    if (supportsDeflate() && !u.searchParams.has('enc')) u.searchParams.set('enc', 'deflate')
    const raw = token ? new WebSocket(u.toString(), ['corra.v1', token]) : new WebSocket(u.toString())
    raw.binaryType = 'arraybuffer'
    return new BrowserSocket(raw)
  }

  private listen() {
    if (typeof window === 'undefined' || typeof document === 'undefined') return
    const wake = () => this.wake()
    const offline = () => {
      if (!this.stopped) this.probe(this.probeTimeout(WAKE_PROBE_TIMEOUT_MS))
    }
    const visible = () => {
      if (document.visibilityState === 'hidden') {
        this.wasHidden = true
      } else if (document.visibilityState === 'visible') {
        const fast = this.wasHidden
        this.wasHidden = false
        this.wake(fast)
      }
    }
    window.addEventListener('online', wake)
    window.addEventListener('offline', offline)
    window.addEventListener('focus', wake)
    document.addEventListener('visibilitychange', visible)
    this.unlisten = () => {
      window.removeEventListener('online', wake)
      window.removeEventListener('offline', offline)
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
    const ws = this.factory()
    this.ws = ws
    this.rxQueue = []
    this.rxDraining = false
    let opened = false
    this.connectTimer = setTimeout(() => this.drop(ws), CONNECT_TIMEOUT_MS)
    ws.onopen = () => {
      opened = true
      this.hadOpen = true
      this.recordRtt(Math.round((Date.now() - this.connectingSince) / 2))
      clearTimeout(this.connectTimer)
      clearTimeout(this.quickTimer)
      this.quickTimer = setTimeout(() => {
        this.quickUsed = false
      }, QUICK_REOPEN_GRACE_MS)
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
      if (this.ws !== ws) return
      this.noteAlive()
      if (typeof ev.data === 'string' || ev.data instanceof ArrayBuffer) {
        this.enqueueRx(ws, ev.data)
      }
    }
    ws.onclose = (ev) => this.lost(ws, opened, ev?.code)
  }

  private enqueueRx(ws: ConnSocket, item: string | ArrayBuffer) {
    if (!this.rxDraining && typeof item === 'string') {
      this.deliver(item)
      return
    }
    this.rxQueue.push(item)
    if (!this.rxDraining) void this.drainRx(ws)
  }

  private async drainRx(ws: ConnSocket) {
    this.rxDraining = true
    try {
      while (this.rxQueue.length && this.ws === ws) {
        const item = this.rxQueue.shift()!
        if (typeof item === 'string') {
          this.deliver(item)
          continue
        }
        try {
          const text = await inflate(item)
          if (this.ws === ws) this.deliver(text)
        } catch (e) {
          console.warn("couldn't decompress a hub message", e)
        }
      }
    } finally {
      this.rxDraining = false
    }
  }

  private noteAlive() {
    this.rxSeq++
    if (this.probing) {
      clearTimeout(this.probing)
      this.probing = undefined
    }
    this.beat()
  }

  private signOutFromMessage() {
    const ws = this.ws
    if (!ws) {
      this.stopped = true
      this.setState('closed')
      this.onSignedOut?.()
      return
    }
    ws.onopen = null
    ws.onmessage = null
    ws.onclose = null
    try {
      ws.close()
    } catch (e) {
      console.warn("couldn't close the signed-out socket", e)
    }
    this.lost(ws, true, SIGNED_OUT)
  }

  private deliver(text: string) {
    const msg = JSON.parse(text) as HubToApp
    if (msg.t === 'signed_out') {
      this.signOutFromMessage()
      return
    }
    if (msg.t === 'reply') {
      this.onMessage(msg)
      const p = this.pending.get(msg.id)
      if (!p) return
      this.pending.delete(msg.id)
      if (p.again) this.setUnsent((n) => Math.max(0, n - 1))
      clearTimeout(p.timer)
      if (msg.err) p.reject(new Error(msg.err))
      else p.resolve(msg.ok)
      return
    }
    this.onMessage(msg)
  }

  private lost(ws: ConnSocket, opened: boolean, code?: number, now = false) {
    if (this.ws !== ws) return
    this.ws = undefined
    clearTimeout(this.connectTimer)
    clearTimeout(this.heartbeat)
    clearTimeout(this.probing)
    clearTimeout(this.quickTimer)
    this.probing = undefined
    const signedOut = code === SIGNED_OUT
    if (signedOut) this.stopped = true
    this.setState('closed')
    for (const [id, p] of Array.from(this.pending)) {
      if (!p.sent && !this.stopped) continue
      clearTimeout(p.timer)
      if (p.again && !this.stopped) {
        p.sent = false
        this.queue.push(id)
      } else {
        this.pending.delete(id)
        if (p.again) this.setUnsent((n) => Math.max(0, n - 1))
        this.noLongerWaits(p)
        p.reject(new Error('Lost the connection'))
      }
    }
    this.queue.sort((a, b) => a - b)
    if (signedOut) {
      this.onSignedOut?.()
      return
    }
    if (!opened) {
      this.fails++
      if (!this.hadOpen || this.fails === 3) this.onRefused?.()
    }
    if (this.stopped) return
    if (now || (opened && !this.quickUsed)) {
      if (!now) this.quickUsed = true
      this.backoff = 400
      this.open()
      return
    }
    this.retry = setTimeout(() => this.open(), this.backoff)
    this.backoff = Math.min(this.backoff * 2, 8000)
  }

  private drop(ws: ConnSocket) {
    if (this.ws !== ws) return
    const opened = ws.readyState === OPEN
    ws.onopen = null
    ws.onmessage = null
    ws.onclose = null
    try {
      ws.close()
    } catch (e) {
      console.warn("couldn't close the dropped socket", e)
    }
    this.lost(ws, opened, undefined, true)
  }

  private beat() {
    clearTimeout(this.heartbeat)
    this.heartbeat = setTimeout(() => {
      this.probe()
      this.beat()
    }, HEARTBEAT_MS)
  }

  private recordRtt(sample: number) {
    if (sample <= 0) return
    this.lastRttMs = sample
    this.rttMs = this.rttMs ? Math.round(this.rttMs * 0.7 + sample * 0.3) : sample
  }

  private probeTimeout(floor: number): number {
    const rtt = Math.max(this.rttMs, this.lastRttMs)
    return Math.min(WAKE_PROBE_MAX_MS, Math.max(floor, Math.ceil(rtt * 3)))
  }

  hasUnsent(): boolean {
    return this.unsent() > 0
  }

  probe(timeoutMs = this.probeTimeout(PROBE_TIMEOUT_MS)) {
    const ws = this.ws
    if (!ws || ws.readyState !== OPEN || this.probing) return
    const sentAt = Date.now()
    this.probing = setTimeout(() => this.drop(ws), timeoutMs)
    const id = this.nextId++
    const clear = () => {
      if (this.ws !== ws) return
      clearTimeout(this.probing)
      this.probing = undefined
    }
    const ok = () => {
      this.recordRtt(Date.now() - sentAt)
      clear()
    }
    this.pending.set(id, { resolve: ok, reject: clear, text: JSON.stringify({ op: 'ping', id }), sent: false, tried: false, again: false })
    this.transmit(id, this.pending.get(id)!, false)
  }

  wake(fast = false) {
    if (this.stopped) return
    if (!this.ws) this.open()
    else if (this.ws.readyState === OPEN) this.probe(this.probeTimeout(fast ? WAKE_PROBE_TIMEOUT_MS : PROBE_TIMEOUT_MS))
    else if (Date.now() - this.connectingSince > this.probeTimeout(STALE_CONNECT_MS)) this.drop(this.ws)
  }

  private watchCall(id: number, p: Pending, seen: number) {
    p.timer = setTimeout(() => {
      if (!this.pending.has(id)) return
      if (this.rxSeq !== seen) {
        this.watchCall(id, p, this.rxSeq)
        return
      }
      this.probe()
    }, this.probeTimeout(CALL_PROBE_MS))
  }

  private transmit(id: number, p: Pending, watch = true) {
    this.ws!.send(p.text)
    p.sent = true
    if (!p.tried) this.noLongerWaits(p)
    p.tried = true
    if (watch) this.watchCall(id, p, this.rxSeq)
  }

  close(): Unanswered[] {
    this.stopped = true
    clearTimeout(this.retry)
    clearTimeout(this.heartbeat)
    clearTimeout(this.connectTimer)
    clearTimeout(this.probing)
    clearTimeout(this.quickTimer)
    const unanswered: Unanswered[] = []
    for (const p of this.pending.values()) {
      clearTimeout(p.timer)
      if (p.again && p.body) unanswered.push({ body: p.body, tried: p.tried, resolve: p.resolve, reject: p.reject })
      else p.reject(new Error('Lost the connection'))
    }
    this.pending.clear()
    this.queue = []
    this.setUnsent(0)
    this.setWaiting(() => [])
    this.unlisten?.()
    this.ws?.close()
    return unanswered
  }

  takeOver(unanswered: Unanswered[]) {
    for (const { body, tried, resolve, reject } of unanswered) this.start(body, resolve, reject, tried)
  }

  call<C extends AppCall>(body: C): Promise<Reply<C>> {
    return new Promise<Reply<C>>((resolve, reject) => this.start(body, resolve as (v: unknown) => void, reject))
  }

  withdraw(message: string, edit: boolean): boolean {
    for (const [id, p] of this.pending) {
      if (p.tried || messageId(p.body) !== message) continue
      this.pending.delete(id)
      this.queue = this.queue.filter((q) => q !== id)
      this.setUnsent((n) => Math.max(0, n - 1))
      this.noLongerWaits(p)
      p.reject(new Withdrawn(edit))
      return true
    }
    return false
  }

  private noLongerWaits(p: Pending) {
    const message = messageId(p.body)
    if (message) this.setWaiting((ids) => (ids.includes(message) ? ids.filter((i) => i !== message) : ids))
  }

  private start(body: AppCall, resolve: (v: unknown) => void, reject: (e: Error) => void, tried = false) {
    const id = this.nextId++
    const text = JSON.stringify({ ...body, id })
    const message = messageId(body)
    const again = repeats(body)
    const p: Pending = { body, resolve, reject, text, sent: false, tried, again }
    if (this.ws?.readyState === OPEN) {
      this.pending.set(id, p)
      if (again) this.setUnsent((n) => n + 1)
      this.transmit(id, p)
    } else if (this.queue.length < 200) {
      this.pending.set(id, p)
      if (again) this.setUnsent((n) => n + 1)
      if (message && !tried) this.setWaiting((ids) => [...ids, message])
      this.queue.push(id)
    } else reject(new Error('Not connected'))
  }
}
