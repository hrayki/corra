export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }
const calls: Call[] = []
let signedIn = false
;(window as unknown as { calls: Call[] }).calls = calls

const missed = () =>
  signedIn ? [] : [{ agent: 'antigravity', error: 'Antigravity needs a Google sign-in on this machine', sign_in: true }]

export function call(c: Call): Promise<unknown> {
  calls.push(c)
  if (c.op === 'agent_sessions') {
    const sessions = signedIn ? [{ agent: 'antigravity', id: 's1', cwd: '/home/me/app', title: 'Fix the build', updated_at: 1 }] : []
    return Promise.resolve({ sessions, missed: missed() })
  }
  if (c.op === 'agent_sign_in') return Promise.resolve({ attempt: 'sign-in-1', url: 'https://example.test/sign-in' })
  if (c.op === 'agent_finish_sign_in') {
    signedIn = c.code === 'good-code'
    return signedIn ? Promise.resolve(null) : Promise.reject(new Error("That sign-in didn't work"))
  }
  return Promise.resolve(null)
}
