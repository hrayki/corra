export * from '../../src/lib/transport'

import type { HubSettings } from '../../src/proto/HubSettings.ts'

export type Call = {
  op: string
  settings?: unknown
  version?: string
  machine?: string
  anyway?: boolean
  thread?: string
  hidden?: boolean
  label?: string
  var?: string
  value?: string
}

declare global {
  interface Window {
    settingsCalls: Call[]
    appInstalls?: number
    settingsRules: { hold: boolean; release: () => void }
  }
}

const calls: Call[] = []
window.settingsCalls = calls

let current: HubSettings = {
  retention_days: 30,
  auto_settle_days: 3,
  auto_resume: true,
  compact_idle: true,
  compact_over: 200000,
  auto_compact_window: 'auto',
  notify: { needs: true, done: true, failed: true },
  phone: false,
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

export function initialSettings(): HubSettings {
  return current
}

let heldRules: (() => void) | null = null

window.settingsRules = {
  hold: false,
  release() {
    const run = heldRules
    heldRules = null
    run?.()
  },
}

function applySettings(change: Partial<HubSettings> & Record<string, unknown>): HubSettings {
  if ('agent_rules' in change) {
    current = { ...current, agents: { ...current.agents, rules: String(change.agent_rules ?? '') } }
  } else {
    current = { ...current, ...change } as HubSettings
  }
  return current
}

const env: { key: string; label: string; var: string }[] = []

export function call(c: Call): Promise<unknown> {
  calls.push(c)
  if (c.op === 'list_env') return Promise.resolve([...env])
  if (c.op === 'set_env') {
    const saved = { key: `e${env.length}`, label: c.label ?? '', var: c.var ?? '' }
    env.push(saved)
    return Promise.resolve(saved)
  }
  if (c.op === 'hub_version') {
    const update = new URLSearchParams(location.search).has('updates') ? { update: 'v0.18.0', changes: 'https://hub.test/changes' } : {}
    return Promise.resolve({
      ...update,
      version: '2026.12.17-120000-abcdef0',
      managed: true,
      latest: '2026.12.17-120000-abcdef0',
      checked_at: Date.now(),
      trial: false,
      previous_too_old: false,
    })
  }
  if (c.op === 'sessions' || c.op === 'list_secrets') return Promise.resolve([])
  if (c.op === 'set_settings') {
    const change = (c.settings ?? {}) as Partial<HubSettings> & Record<string, unknown>
    if ('agent_rules' in change && window.settingsRules.hold) {
      return new Promise((resolve) => {
        heldRules = () => resolve(applySettings(change))
      })
    }
    return Promise.resolve(applySettings(change))
  }
  if (c.op === 'destroy_machine') return Promise.resolve({ unsaved: c.anyway ? [] : ['t-unsaved'] })
  if (c.op === 'get_settings') return Promise.resolve(current)
  return Promise.resolve({})
}
