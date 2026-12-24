import type { LocalState } from '../proto/LocalState.ts'
import { deviceToken } from './auth.ts'
import type { CorraDesktopApi } from './bridge.ts'
import type { ConnSocket } from './conn.ts'
import { hostOf } from './model.ts'

const CONNECTING = 0
const OPEN = 1
const CLOSED = 3
const USE_HUB_ID = 0

let nextPipe = 1

export type ConnectionChoice =
  | { kind: 'runner'; linked: true; hubUrl: string }
  | { kind: 'runner'; linked: false; hubUrl: null }
  | { kind: 'hub'; hubUrl: string }
  | { kind: 'none' }

function isLoopback(hostname: string): boolean {
  const host = hostname.toLowerCase()
  return host === 'localhost' || host === '127.0.0.1' || host === '[::1]' || host === '::1'
}

function sameHub(a: string, b: string): boolean {
  let x: URL
  let y: URL
  try {
    x = new URL(a.trim())
    y = new URL(b.trim())
  } catch {
    return hostOf(a.trim()) === hostOf(b.trim())
  }
  if (x.protocol !== y.protocol || x.port !== y.port) return false
  return x.hostname === y.hostname || (isLoopback(x.hostname) && isLoopback(y.hostname))
}

export function chooseConnection(activeUrl: string | null | undefined, runner: Pick<LocalState, 'hub_url'> | null): ConnectionChoice {
  const active = activeUrl?.trim() || null
  if (active) {
    if (runner && runner.hub_url.trim() && sameHub(runner.hub_url, active)) {
      return { kind: 'runner', linked: true, hubUrl: active }
    }
    return { kind: 'hub', hubUrl: active }
  }
  if (runner) return { kind: 'runner', linked: false, hubUrl: null }
  return { kind: 'none' }
}

type RunnerReply = { t?: unknown; id?: unknown; err?: unknown }

type RunnerPipeApi = CorraDesktopApi['local']

function parseLine(line: string): RunnerReply | null {
  try {
    const value: unknown = JSON.parse(line)
    return value && typeof value === 'object' ? (value as RunnerReply) : null
  } catch (e) {
    console.warn("couldn't read a runner line", e)
    return null
  }
}

export class RunnerPipeSocket implements ConnSocket {
  readyState = CONNECTING
  onopen: ((ev?: unknown) => void) | null = null
  onmessage: ((ev: { data: string | ArrayBuffer }) => void) | null = null
  onclose: ((ev?: { code?: number }) => void) | null = null
  private readonly local: RunnerPipeApi
  private readonly linked: boolean
  private readonly pipe = nextPipe++
  private readonly offLine: () => void
  private readonly offConnected: () => void
  private detached = false
  private handshaking = false

  constructor(local: RunnerPipeApi, linked: boolean) {
    this.local = local
    this.linked = linked
    this.offLine = local.onLine((e) => {
      if (e.pipe === this.pipe) this.receive(e.line)
    })
    this.offConnected = local.onConnected((e) => {
      if (e.pipe === this.pipe) this.onPipe(e.up)
    })
    void local.open(this.pipe).catch((e) => {
      console.warn("couldn't open the runner pipe", e)
      this.fail()
    })
  }

  send(data: string) {
    if (this.readyState !== OPEN) return
    void this.local.send(this.pipe, data).catch((e) => {
      console.warn("couldn't send on the runner pipe", e)
      this.fail()
    })
  }

  close() {
    if (this.detached) return
    this.detach()
    void this.local.close(this.pipe).catch((e) => console.warn("couldn't close the runner pipe", e))
  }

  private detach() {
    this.detached = true
    this.offLine()
    this.offConnected()
    this.readyState = CLOSED
  }

  private fail(code?: number, closePipe = true) {
    if (this.detached) return
    this.detach()
    if (closePipe) void this.local.close(this.pipe).catch((e) => console.warn("couldn't close the runner pipe", e))
    this.onclose?.({ code })
  }

  private onPipe(up: boolean) {
    if (this.detached) return
    if (!up) {
      this.fail(undefined, false)
      return
    }
    if (this.readyState === OPEN) return
    if (!this.linked) {
      this.becomeOpen()
      return
    }
    if (this.handshaking) return
    this.handshaking = true
    const token = deviceToken() ?? ''
    void this.local.send(this.pipe, JSON.stringify({ op: 'use_hub', token, catches_up: true, id: USE_HUB_ID })).catch((e) => {
      console.warn("couldn't ask the runner to use the hub", e)
      this.fail()
    })
  }

  private receive(line: string) {
    if (this.detached) return
    if (this.readyState === OPEN) {
      this.onmessage?.({ data: line })
      return
    }
    if (!this.handshaking) return
    const reply = parseLine(line)
    if (!reply || reply.t !== 'reply' || reply.id !== USE_HUB_ID) return
    this.handshaking = false
    if (typeof reply.err === 'string' && reply.err) {
      this.fail(4401)
      return
    }
    this.becomeOpen()
  }

  private becomeOpen() {
    this.readyState = OPEN
    this.onopen?.()
  }
}
