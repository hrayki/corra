export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }

declare global {
  interface Window {
    panelCalls: Call[]
    endTerminals: () => void
  }
}

window.panelCalls = []

const added = (from: number, lines: number) => Array.from({ length: lines }, (_, i) => `+line ${from + i}`).join('\n')
const longDiff = `diff --git a/lock.yaml b/lock.yaml
--- a/lock.yaml
+++ b/lock.yaml
@@ -0,0 +1,400 @@ first part
${added(1, 400)}
@@ -0,0 +401,1300 @@ second part
${added(401, 1300)}
`

const terminals = new Map<string, string>()
window.endTerminals = () => terminals.clear()

export function call(c: Call): Promise<unknown> {
  window.panelCalls.push(c)
  if (c.op === 'list_dir') return Promise.resolve({ path: String(c.path), entries: [] })
  if (c.op === 'changes') return Promise.resolve([{ repo: '.', base: 'abc', files: [{ path: 'lock.yaml', added: 1200, removed: 0 }] }])
  if (c.op === 'git') return Promise.resolve({ code: 0, stdout: longDiff, stderr: '' })
  if (c.op === 'term_open') {
    const term = `term-${c.thread}`
    terminals.set(term, terminals.has(term) ? btoa('$ ') : '')
    return Promise.resolve({ term: `term-${c.thread}` })
  }
  if (c.op === 'term_attach')
    return terminals.has(String(c.term))
      ? Promise.resolve({ data: terminals.get(String(c.term)) })
      : Promise.reject(new Error('that terminal has closed'))
  return Promise.resolve(null)
}
