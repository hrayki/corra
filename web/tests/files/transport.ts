export * from '../../src/lib/transport'

type Call = { op: string; [k: string]: unknown }

window.filesCalls = []

const files: Record<string, { size: number; truncated: boolean; text: string }> = {
  'big.txt': { size: 6_000_000, truncated: true, text: 'start of big file\n' },
  'small.txt': { size: 18, truncated: false, text: 'all of small file\n' },
}

export function call(c: Call): Promise<unknown> {
  window.filesCalls.push(c)
  if (c.op === 'list_dir') return Promise.resolve({ path: String(c.path), entries: [] })
  if (c.op === 'read_file') {
    const f = files[String(c.path)]
    if (!f) return Promise.reject(new Error('No such file'))
    return Promise.resolve({ path: String(c.path), ...f, base64: null })
  }
  if (c.op === 'prepare_download') return Promise.resolve({ url: '#download' })
  if (c.op === 'git') return Promise.resolve({ code: 0, stdout: '', stderr: '' })
  return Promise.resolve(null)
}

declare global {
  interface Window {
    filesCalls: Call[]
  }
}
