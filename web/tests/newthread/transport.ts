export * from '../../src/lib/transport'

export type Call = { op: string; project?: string; agent?: string; cwd?: string; input?: { type: string; text?: string; name?: string }[] }

declare global {
  interface Window {
    newThreadCalls: Call[]
    holdCreate?: Promise<void>
  }
}

window.newThreadCalls = []

export function call(c: Call): Promise<unknown> {
  window.newThreadCalls.push(c)
  if (c.op === 'create_thread') return (window.holdCreate ?? Promise.resolve()).then(() => ({ id: 't-created' }))
  if (c.op === 'send') return Promise.resolve({ queued: false })
  return Promise.resolve({})
}
