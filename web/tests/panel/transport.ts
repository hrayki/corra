export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }

declare global {
  interface Window {
    panelCalls: Call[]
    endTerminals: () => void
  }
}

window.panelCalls = []

const terminals = new Map<string, string>()
window.endTerminals = () => terminals.clear()

export function call(c: Call): Promise<unknown> {
  window.panelCalls.push(c)
  if (c.op === 'list_dir') return Promise.resolve({ path: String(c.path), entries: [] })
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
