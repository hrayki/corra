export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }

declare global {
  interface Window {
    panelCalls: Call[]
  }
}

window.panelCalls = []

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
  if (c.op === 'git') return Promise.resolve({ code: 0, stdout: '', stderr: '' })
  if (c.op === 'prepare_download') return Promise.resolve({ url: '#download' })
  return Promise.resolve(null)
}
