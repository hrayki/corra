export * from '../../src/lib/transport'

const calls: unknown[] = []
;(window as unknown as { calls: unknown[] }).calls = calls

export function call(c: unknown): Promise<never> {
  calls.push(c)
  return new Promise(() => {})
}
