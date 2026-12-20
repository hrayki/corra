export * from '../../src/lib/transport'

export type Call = { op: string; project?: string; agent?: string; cwd?: string }

declare global {
  interface Window {
    newThreadCalls: Call[]
  }
}

window.newThreadCalls = []

export function call(c: Call): Promise<unknown> {
  window.newThreadCalls.push(c)
  if (c.op === 'create_thread') return Promise.resolve({ id: 't-created' })
  if (c.op === 'send') return Promise.resolve({ queued: false })
  return Promise.resolve({})
}
