export * from '../../src/lib/transport'

import { hear, type Call } from '../heard'
import type { EnvSecret } from '../../src/proto/EnvSecret.ts'
import type { HubSettings } from '../../src/proto/HubSettings.ts'
import type { ProviderInfo } from '../../src/proto/ProviderInfo.ts'
import type { SignedIn } from '../../src/proto/SignedIn.ts'

declare global {
  interface Window {
    appInstalls?: number
    settingsRules: { hold: boolean; release: () => void }
  }
}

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

const env: EnvSecret[] = []
const device = (id: string, title: string): SignedIn => ({
  id,
  title,
  current: id === 'here',
  push: false,
  method: 'key',
  form: 'desktop',
  created: 1,
  used: 1,
  expires: Date.now() + 86_400_000,
})
let devices = [device('here', 'This browser'), device('tablet', 'Old tablet')]
const secrets = new Set<string>()

const provider = (p: Pick<ProviderInfo, 'name' | 'label' | 'creates_machines'> & Partial<ProviderInfo>): ProviderInfo => ({
  about: '',
  credentials: [],
  kinds: [],
  connected: true,
  billed: '',
  changes: '',
  kinds_share_disk: false,
  ...p,
})

const key = (name: string, label: string, optional = false) => ({ name, label, hint: '', set: secrets.has(name), optional })

export const providers = (): ProviderInfo[] => [
  provider({ name: 'modal', label: 'Modal', creates_machines: true }),
  provider({ name: 'agent37', label: 'Agent37', creates_machines: true }),
  provider({ name: 'existing', label: 'Paired machine', creates_machines: false }),
  provider({
    name: 'daytona',
    label: 'Daytona',
    creates_machines: true,
    connected: secrets.has('daytona.api_key'),
    credentials: [key('daytona.api_key', 'Daytona API key')],
  }),
  provider({ name: 'server', label: 'Your servers', creates_machines: true, credentials: [key('hetzner.token', 'Hetzner token', true)] }),
]

const version = () => ({
  ...(new URLSearchParams(location.search).has('updates') ? { update: 'v0.18.0', changes: 'https://hub.test/changes' } : {}),
  version: '2026.12.17-120000-abcdef0',
  managed: true,
  latest: '2026.12.17-120000-abcdef0',
  checked_at: Date.now(),
  trial: false,
  previous_too_old: false,
})

let pushes = false

function saveEnv(c: Call) {
  const saved = { key: String(c.key ?? `e${env.length}`), label: String(c.label), var: String(c.var) }
  env.push(saved)
  return saved
}

function saveSettings(change: Partial<HubSettings> & Record<string, unknown>) {
  if (!('agent_rules' in change && window.settingsRules.hold)) return applySettings(change)
  return new Promise((resolve) => (heldRules = () => resolve(applySettings(change))))
}

function answer(c: Call): unknown {
  switch (c.op) {
    case 'list_mcp':
      return []
    case 'list_env':
      return [...env]
    case 'set_env':
      return saveEnv(c)
    case 'delete_env':
      return void env.splice(
        env.findIndex((e) => e.key === c.key),
        1,
      )
    case 'list_secrets':
      return [...secrets]
    case 'set_secret':
      return void secrets.add(String(c.name))
    case 'delete_secret':
      return void secrets.delete(String(c.name))
    case 'list_providers':
      return providers()
    case 'push_key':
      return { key: 'BAUG', on: pushes }
    case 'push_subscribe':
      return void (pushes = true)
    case 'push_unsubscribe':
      return void (pushes = false)
    case 'hub_version':
      return version()
    case 'github_auth':
    case 'github_cancel_sign_in':
    case 'github_sign_out':
    case 'plan_auth':
    case 'plan_cancel_sign_in':
    case 'plan_sign_out':
      return { state: 'signed_out' }
    case 'sessions':
      return devices
    case 'revoke_session':
      return void (devices = devices.filter((d) => d.id !== c.session))
    case 'get_settings':
      return current
    case 'set_settings':
      return saveSettings((c.settings ?? {}) as Partial<HubSettings> & Record<string, unknown>)
    case 'destroy_machine':
      return { unsaved: c.anyway ? [] : ['t-unsaved'] }
    default:
      return {}
  }
}

export const call = (c: Call) => hear(c, answer)
