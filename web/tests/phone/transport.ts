export * from '../../src/lib/transport'

import type { HubSettings } from '../../src/proto/HubSettings.ts'
import type { PhoneStatus } from '../../src/proto/PhoneStatus.ts'

export type Call = { op: string; action?: { do?: string; text?: string }; input?: unknown }

declare global {
  interface Window {
    phoneCalls: Call[]
  }
}

const calls: Call[] = []
window.phoneCalls = calls

const settings: HubSettings = {
  retention_days: 30,
  auto_settle_days: 3,
  auto_resume: true,
  compact_idle: true,
  compact_over: 200000,
  auto_compact_window: 'auto',
  notify: { needs: true, done: true, failed: true },
  phone: true,
  phone_size: '4x8',
  idle_minutes: 15,
  max_temporary_machines_per_project: 3,
  max_temporary_machines_total: 6,
  max_rented_servers: 2,
  max_rental_cost: 50,
  speech_model: 'nano',
  speech_language: null,
  agents: {
    rules: '',
    skills: [],
    git_name: '',
    git_email: '',
    memory: false,
    attribution: false,
    telemetry: false,
  },
}

const base = { enabled: true, machine: 'm-phone', provider: 'agent37', sizes: ['4x8'] }
let current: PhoneStatus = { ...base, user: false, holder: 't-phone' }
let shotGate: Promise<void> | undefined
let releaseHeldShot: (() => void) | undefined

export function holdShot() {
  shotGate = new Promise<void>((resolve) => {
    releaseHeldShot = resolve
  })
}

export function releaseShot() {
  releaseHeldShot?.()
  releaseHeldShot = undefined
}

export function initialSettings(): HubSettings {
  return settings
}

export function call(c: Call): Promise<unknown> {
  calls.push(c)
  if (c.op === 'phone_open' || c.op === 'phone_status' || c.op === 'phone_close') return Promise.resolve(structuredClone(current))
  if (c.op === 'phone_take_over') {
    current = current.user ? { ...base, user: false } : { ...base, user: true }
    return Promise.resolve(structuredClone(current))
  }
  if (c.op === 'phone') {
    if (c.action?.do === 'shot') {
      const shot = {
        image: { data: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9ZQmcAAAAASUVORK5CYII=' },
        width: 360,
        height: 800,
      }
      const gate = shotGate
      shotGate = undefined
      return gate ? gate.then(() => shot) : Promise.resolve(shot)
    }
    return Promise.resolve(null)
  }
  if (c.op === 'phone_input') return Promise.resolve(null)
  return Promise.resolve(null)
}
