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
  if (c.op === 'changes')
    return Promise.resolve([
      {
        repo: '.',
        base: 'HEAD',
        branch: null,
        files: [{ path: 'src/app.ts', added: 3, removed: 1, binary: false, untracked: false }],
      },
    ])
  if (c.op === 'list_dir')
    return Promise.resolve({
      path: String(c.path),
      entries:
        String(c.path) === '.'
          ? [
              { name: 'src', dir: true, link: false, size: 0 },
              { name: 'README.md', dir: false, link: false, size: 20 },
            ]
          : [{ name: 'app.ts', dir: false, link: false, size: 12 }],
    })
  if (c.op === 'read_file') return Promise.resolve({ path: String(c.path), size: 12, truncated: false, text: 'export {}\n', base64: null })
  if (c.op === 'term_open') {
    const term = `term-${c.thread}`
    terminals.set(term, terminals.has(term) ? btoa('$ ') : '')
    return Promise.resolve({ term: `term-${c.thread}` })
  }
  if (c.op === 'term_attach')
    return terminals.has(String(c.term))
      ? Promise.resolve({ data: terminals.get(String(c.term)) })
      : Promise.reject(new Error('that terminal has closed'))
  if (c.op === 'git') return Promise.resolve({ code: 0, stdout: '', stderr: '' })
  if (c.op === 'prepare_download') return Promise.resolve({ url: '#download' })
  return Promise.resolve(null)
}
