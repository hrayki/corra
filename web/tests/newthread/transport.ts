export * from '../../src/lib/transport'

type Folder = {
  path: string
  exists: boolean
  git: boolean
  parent: string | null
  home: string
  entries: { name: string; path: string; git: boolean }[]
}

export type Call = {
  op: string
  fresh?: boolean
  project?: string
  agent?: string
  cwd?: string
  input?: { type: string; text?: string; name?: string }[]
}

declare global {
  interface Window {
    newThreadCalls: Call[]
    holdCreate?: Promise<void>
    machineFolders?: Record<string, string[]>
  }
}

window.newThreadCalls = []

function folder(asked: string): Folder {
  const tree = window.machineFolders
  if (!tree) throw new Error('the machine did not answer')
  const at = asked.replace(/^~/, '/root')
  const up = (path: string) => path.split('/').slice(0, -1).join('/')
  const exists = at in tree
  const dir = exists ? at : up(at)
  const start = exists ? '' : at.slice(dir.length + 1)
  const names = (tree[dir] ?? []).filter((name) => name.startsWith(start))
  const entries = names.map((name) => ({ name, path: `${dir}/${name}`, git: false }))
  return { path: dir, exists, git: false, parent: up(dir) || null, home: '/root', entries }
}

export function call(c: Call & { path?: string }): Promise<unknown> {
  window.newThreadCalls.push(c)
  if (c.op === 'create_thread') return (window.holdCreate ?? Promise.resolve()).then(() => ({ id: 't-created' }))
  if (c.op === 'list_folders') return Promise.resolve().then(() => folder(c.path ?? ''))
  if (c.op === 'send') return Promise.resolve({ queued: false })
  return Promise.resolve({})
}
