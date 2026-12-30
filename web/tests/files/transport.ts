import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

declare global {
  interface Window {
    answerFolder: (names: string[]) => void
  }
}

function answer(c: Call): unknown {
  switch (c.op) {
    case 'list_dir':
      if (location.search !== '?slow') return { path: String(c.path), entries: [] }
      return new Promise((resolve) => {
        window.answerFolder = (names) => resolve({ path: String(c.path), entries: names.map((name) => ({ name, dir: false, size: 1 })) })
      })
    case 'read_file':
      return { path: String(c.path), size: 6_000_000, truncated: true, text: 'start of big file\n', base64: null }
    case 'prepare_download':
      return { url: '#download' }
    case 'git':
      return { code: 0, stdout: '', stderr: '' }
    default:
      return null
  }
}

export const call = (c: Call) => hear(c, answer)
