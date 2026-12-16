export * from '../../src/lib/transport'

const calls: unknown[] = []
;(window as unknown as { calls: unknown[] }).calls = calls

export function call(c: { op: string }): Promise<unknown> {
  calls.push(c)
  return Promise.resolve(c.op === 'send' ? { queued: false } : {})
}
