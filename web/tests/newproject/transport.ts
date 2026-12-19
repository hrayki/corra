export * from '../../src/lib/transport'

export type Call = { op: string; name?: string; provider?: string; kind?: string; size?: string; disk_gb?: number }

declare global {
  interface Window {
    newProjectCalls: Call[]
  }
}

window.newProjectCalls = []

export function call(c: Call): Promise<unknown> {
  window.newProjectCalls.push(c)
  if (c.op === 'list_env') return Promise.resolve([])
  if (c.op === 'create_project')
    return Promise.resolve({
      id: 'p-new',
      name: c.name ?? '',
      repos: [],
      provider: c.provider ?? 'modal',
      kind: c.kind,
      size: c.size ?? '4x8',
      disk_gb: c.disk_gb,
      settings: {},
      rules: '',
      tools: [],
      packages: [],
      script: '',
      env: [],
      allow_main: false,
      trusted: false,
      created_at: 1,
    })
  return Promise.resolve(null)
}
