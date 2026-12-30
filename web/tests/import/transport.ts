import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

export const call = (c: Call) =>
  hear(c, () => {
    if (c.op === 'agent_sign_in') return { attempt: 'sign-in-1', url: 'https://example.test/sign-in' }
    if (c.op === 'agent_finish_sign_in' && c.code !== 'good-code') throw new Error("That sign-in didn't work")
    return null
  })
