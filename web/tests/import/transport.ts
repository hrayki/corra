import { hear, type Call } from '../heard'

declare global {
  interface Window {
    signedIn: () => void
  }
}

export * from '../../src/lib/transport'

export const call = (c: Call) =>
  hear(c, () => {
    if (c.op === 'agent_sign_in' && c.agent === 'codex')
      return { attempt: 'sign-in-2', url: 'https://example.test/device', code: 'ABCD-1234', expires_at: Date.now() + 900_000 }
    if (c.op === 'agent_finish_sign_in' && !c.code) return new Promise((done) => (window.signedIn = () => done(null)))
    if (c.op === 'agent_sign_in') return { attempt: 'sign-in-1', url: 'https://example.test/sign-in' }
    if (c.op === 'agent_finish_sign_in' && c.code !== 'good-code') throw new Error("That sign-in didn't work")
    return null
  })
