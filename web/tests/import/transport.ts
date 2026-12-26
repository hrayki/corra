export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }
const calls: Call[] = []
;(window as unknown as { calls: Call[] }).calls = calls

export function call(c: Call): Promise<unknown> {
  calls.push(c)
  if (c.op === 'agent_sign_in') return Promise.resolve({ attempt: 'sign-in-1', url: 'https://example.test/sign-in' })
  if (c.op === 'agent_finish_sign_in' && c.code !== 'good-code') return Promise.reject(new Error("That sign-in didn't work"))
  return Promise.resolve(null)
}
