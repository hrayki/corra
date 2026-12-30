import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

declare global {
  interface Window {
    endTerminals: () => void
  }
}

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

function answer(c: Call): unknown {
  switch (c.op) {
    case 'list_dir':
      return { path: String(c.path), entries: [] }
    case 'changes':
      return [{ repo: '.', base: 'abc', branch: null, files: [{ path: 'lock.yaml', added: 1200, removed: 0 }] }]
    case 'git':
      return { code: 0, stdout: longDiff, stderr: '' }
    case 'term_open': {
      const term = `term-${c.thread}`
      terminals.set(term, terminals.has(term) ? btoa('$ ') : '')
      return { term }
    }
    case 'term_attach':
      if (!terminals.has(String(c.term))) throw new Error('that terminal has closed')
      return { data: terminals.get(String(c.term)) }
    default:
      return null
  }
}

export const call = (c: Call) => hear(c, answer)
