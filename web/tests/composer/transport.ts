export * from '../../src/lib/transport'

const calls: unknown[] = []
const replies: Record<string, unknown> = {}
;(window as unknown as { calls: unknown[]; replies: Record<string, unknown> }).calls = calls
;(window as unknown as { replies: Record<string, unknown> }).replies = replies

export function call(c: { op: string }): Promise<unknown> {
  calls.push(c)
  const reply = replies[c.op]
  if (typeof reply === 'function') return (reply as () => Promise<unknown>)()
  if (c.op in replies) return Promise.resolve(reply)
  return Promise.resolve(c.op === 'send' ? { queued: false } : {})
}
