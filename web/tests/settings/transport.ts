export * from '../../src/lib/transport'

type Call = { op: string }

export function call(c: Call): Promise<unknown> {
  if (c.op === 'hub_version') return new Promise(() => {})
  if (c.op === 'sessions' || c.op === 'list_secrets') return Promise.resolve([])
  return Promise.resolve({})
}
