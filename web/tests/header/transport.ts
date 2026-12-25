export * from '../../src/lib/transport'

export function call(c: { op: string }): Promise<unknown> {
  return c.op === 'subscribe' ? new Promise(() => {}) : Promise.resolve(null)
}
