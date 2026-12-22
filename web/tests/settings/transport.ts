export * from '../../src/lib/transport'

import type { HubSettings } from '../../src/proto/HubSettings.ts'

export type Call = {
  op: string
  settings?: unknown
  name?: string
  version?: string
  machine?: string
  thread?: string
  hidden?: boolean
  use_hub_logins?: boolean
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
  } else if ('agent_memory' in change || 'ai_attribution' in change || 'agent_telemetry' in change) {
    current = {
      ...current,
      agents: {
        ...current.agents,
        ...('agent_memory' in change ? { memory: !!change.agent_memory } : {}),
        ...('ai_attribution' in change ? { attribution: !!change.ai_attribution } : {}),
        ...('agent_telemetry' in change ? { telemetry: !!change.agent_telemetry } : {}),
      },
    }
  } else if ('git_identity' in change) {
    const id = change.git_identity as { name: string; email: string }
    current = { ...current, agents: { ...current.agents, git_name: id.name, git_email: id.email } }
  } else {
    current = { ...current, ...change } as HubSettings
  }
  return current
}

export function call(c: Call): Promise<unknown> {
  calls.push(c)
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
  if (c.op === 'get_settings') return Promise.resolve(current)
  if (c.op === 'create_pairing_code') {
    return Promise.resolve({
      code: 'ABCD2345',
      expires_in: 600,
      hub_url: 'http://127.0.0.1:7830',
      command: 'corra-runner pair --hub http://127.0.0.1:7830 --code ABCD2345',
    })
  }
  return Promise.resolve({})
}
