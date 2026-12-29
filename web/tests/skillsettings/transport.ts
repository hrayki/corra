export * from '../../src/lib/transport'

import { decodeBytes, encodeBytes } from '../../src/lib/skills.ts'
import type { HubSettings } from '../../src/proto/HubSettings.ts'
import type { SkillFile } from '../../src/proto/SkillFile.ts'

export type RecordedCall = {
  op: string
  name?: string
  files?: SkillFile[]
  [k: string]: unknown
}

declare global {
  interface Window {
    calls: RecordedCall[]
  }
}

const calls: RecordedCall[] = []
window.calls = calls

function encode(text: string): string {
  return encodeBytes(new TextEncoder().encode(text))
}

const initial = (): Record<string, SkillFile[]> => ({
  review: [
    {
      path: 'SKILL.md',
      executable: false,
      data: encode('---\nname: review\ndescription: Review changes carefully\n---\nRead the diff carefully.\n'),
    },
    { path: 'notes.md', executable: false, data: encode('Keep notes short.\n') },
    { path: 'data.bin', executable: false, data: encodeBytes(new Uint8Array([0, 255, 1])) },
  ],
})

const store = new Map(Object.entries(initial()))

function description(files: SkillFile[]): string | null {
  const skill = files.find((f) => f.path === 'SKILL.md')
  if (!skill) return null
  const text = new TextDecoder().decode(decodeBytes(skill.data))
  const head = /^---\r?\n([\s\S]*?)\r?\n---/.exec(text)?.[1]
  const found = head ? /^description:\s*["']?(.*?)["']?\s*$/m.exec(head)?.[1]?.trim() : undefined
  return found || null
}

function settings(): HubSettings {
  return {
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
      skills: [...store.entries()]
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([name, files]) => ({
          name,
          description: description(files),
          files: files.length,
          bytes: files.reduce((n, f) => n + decodeBytes(f.data).length, 0),
        })),
      git_name: '',
      git_email: '',
      memory: false,
      attribution: false,
      telemetry: false,
    },
  }
}

export function initialSettings(): HubSettings {
  return settings()
}

export function call(c: RecordedCall): Promise<unknown> {
  calls.push(c)
  if (c.op === 'get_skill') {
    const files = store.get(c.name ?? '')
    if (!files) return Promise.reject(new Error(`no skill is named ${c.name}`))
    return Promise.resolve({
      name: c.name,
      files: files.map((f) => ({
        path: f.path,
        size: decodeBytes(f.data).length,
        executable: f.executable,
        data: f.data,
      })),
    })
  }
  if (c.op === 'set_skill') {
    store.set(c.name ?? '', c.files ?? [])
    return Promise.resolve(settings())
  }
  if (c.op === 'delete_skill') {
    store.delete(c.name ?? '')
    return Promise.resolve(settings())
  }
  if (c.op === 'list_secrets') return Promise.resolve([])
  if (c.op === 'chatgpt_auth') return Promise.resolve({ state: 'signed_out' })
  return Promise.resolve(null)
}
