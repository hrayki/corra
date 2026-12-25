export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }

window.filesCalls = []

export function call(c: Call): Promise<unknown> {
  window.filesCalls.push(c)
  if (c.op === 'list_dir' && location.search === '?slow')
    return new Promise((resolve) => {
      window.answerFolder = (names) => resolve({ path: String(c.path), entries: names.map((name) => ({ name, dir: false, size: 1 })) })
    })
  if (c.op === 'list_dir') return Promise.resolve({ path: String(c.path), entries: [] })
  if (c.op === 'read_file')
    return Promise.resolve({ path: String(c.path), size: 6_000_000, truncated: true, text: 'start of big file\n', base64: null })
  if (c.op === 'prepare_download') return Promise.resolve({ url: '#download' })
  if (c.op === 'git') return Promise.resolve({ code: 0, stdout: '', stderr: '' })
  return Promise.resolve(null)
}

declare global {
  interface Window {
    filesCalls: Call[]
    answerFolder: (names: string[]) => void
  }
}
