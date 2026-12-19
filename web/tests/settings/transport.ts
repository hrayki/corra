export * from '../../src/lib/transport'

import type { HubSettings } from '../../src/proto/HubSettings.ts'

export type Call = { op: string; settings?: unknown }

declare global {
  interface Window {
    settingsCalls: Call[]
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

export function call(c: Call): Promise<unknown> {
  calls.push(c)
  if (c.op === 'hub_version') return new Promise(() => {})
  if (c.op === 'sessions' || c.op === 'list_secrets') return Promise.resolve([])
  if (c.op === 'set_settings') {
    current = { ...current, ...(c.settings as Partial<HubSettings>) }
    return Promise.resolve(current)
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
