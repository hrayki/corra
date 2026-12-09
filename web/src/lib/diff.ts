export type DiffLine = { kind: ' ' | '+' | '-'; text: string; old?: number; new?: number }
export type Hunk = { header: string; lines: DiffLine[] }
export type FileDiff = {
  path: string
  oldPath?: string
  status: 'modified' | 'added' | 'deleted' | 'renamed'
  binary: boolean
  hunks: Hunk[]
  added: number
  removed: number
}

const QUOTED = /^"((?:[^"\\]|\\.)*)"/
const ESCAPES: Record<string, number> = { n: 10, t: 9, r: 13, '"': 34, '\\': 92, a: 7, b: 8, f: 12, v: 11 }

function unquote(body: string): string {
  const chars = Array.from(body)
  const bytes: number[] = []
  const utf8 = new TextEncoder()
  for (let i = 0; i < chars.length; i++) {
    if (chars[i] !== '\\') {
      bytes.push(...utf8.encode(chars[i]))
    } else if (/[0-7]/.test(chars[i + 1] ?? '')) {
      bytes.push(parseInt(chars.slice(i + 1, i + 4).join(''), 8))
      i += 3
    } else {
      const c = chars[i + 1] ?? ''
      bytes.push(...(c in ESCAPES ? [ESCAPES[c]] : utf8.encode(c)))
      i += 1
    }
  }
  return new TextDecoder().decode(new Uint8Array(bytes))
}

function gitPath(raw: string): string {
  const q = QUOTED.exec(raw)
  return q ? unquote(q[1]) : raw
}

function headerPaths(rest: string): [string, string] | undefined {
  const first = QUOTED.exec(rest)
  if (first) return [unquote(first[1]), gitPath(rest.slice(first[0].length + 1))]
  if (rest.endsWith('"')) {
    const at = rest.lastIndexOf(' "')
    return at < 0 ? undefined : [rest.slice(0, at), gitPath(rest.slice(at + 1))]
  }
  const m = /^(a\/.*) (b\/.*)$/.exec(rest)
  return m ? [m[1], m[2]] : undefined
}

export function parseDiff(text: string): FileDiff[] {
  const files: FileDiff[] = []
  let f: FileDiff | undefined
  let h: Hunk | undefined
  let oldN = 0
  let newN = 0
  for (const line of text.split('\n')) {
    if (line.startsWith('diff --git ')) {
      const paths = headerPaths(line.slice('diff --git '.length))
      const path = paths?.[1].replace(/^b\//, '') ?? line
      f = { path, status: 'modified', binary: false, hunks: [], added: 0, removed: 0 }
      files.push(f)
      h = undefined
      continue
    }
    if (!f) continue
    if (line.startsWith('new file mode')) f.status = 'added'
    else if (line.startsWith('deleted file mode')) f.status = 'deleted'
    else if (line.startsWith('rename from ')) {
      f.status = 'renamed'
      f.oldPath = gitPath(line.slice(12))
    } else if (line.startsWith('Binary files')) f.binary = true
    else if (line.startsWith('@@')) {
      const m = line.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/)
      oldN = Number(m?.[1] ?? 0)
      newN = Number(m?.[2] ?? 0)
      h = { header: m?.[3]?.trim() ?? '', lines: [] }
      f.hunks.push(h)
    } else if (h) {
      if (line.startsWith('+')) {
        h.lines.push({ kind: '+', text: line.slice(1), new: newN++ })
        f.added++
      } else if (line.startsWith('-')) {
        h.lines.push({ kind: '-', text: line.slice(1), old: oldN++ })
        f.removed++
      } else if (line.startsWith(' ')) h.lines.push({ kind: ' ', text: line.slice(1), old: oldN++, new: newN++ })
    }
  }
  return files
}
