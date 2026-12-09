export type Route =
  | { kind: 'home' }
  | { kind: 'new'; project?: string; machine?: string }
  | { kind: 'new-project' }
  | { kind: 'import'; machine?: string }
  | { kind: 'project'; id: string }
  | { kind: 'thread'; id: string }
  | { kind: 'settings'; page?: string }
  | { kind: 'usage' }
  | { kind: 'pair'; code: string }

export function parse(h: string): Route {
  let m = h.match(/^#\/t\/([0-9a-f-]+)/)
  if (m) return { kind: 'thread', id: m[1] }
  m = h.match(/^#\/settings(?:\/([a-z-]+))?/)
  if (m) return { kind: 'settings', page: m[1] }
  if (h.startsWith('#/new-project')) return { kind: 'new-project' }
  if (h === '#/usage') return { kind: 'usage' }
  m = h.match(/^#\/import(?:\/([0-9a-f-]+))?/)
  if (m) return { kind: 'import', machine: m[1] }
  m = h.match(/^#\/project\/([0-9a-f-]+)/)
  if (m) return { kind: 'project', id: m[1] }
  m = h.match(/^#\/new-machine\/([0-9a-f-]+)/)
  if (m) return { kind: 'new', machine: m[1] }
  m = h.match(/^#\/new(?:\/(.+))?$/)
  if (m) return { kind: 'new', project: m[1] ? decodeURIComponent(m[1]) : undefined }
  m = h.match(/^#\/pair\/([A-Za-z0-9-]+)/)
  if (m) return { kind: 'pair', code: m[1] }
  return { kind: 'home' }
}

export function href(r: Route): string {
  switch (r.kind) {
    case 'home':
      return '#/'
    case 'thread':
      return `#/t/${r.id}`
    case 'settings':
      return r.page ? `#/settings/${r.page}` : '#/settings'
    case 'new-project':
      return '#/new-project'
    case 'usage':
      return '#/usage'
    case 'import':
      return r.machine ? `#/import/${r.machine}` : '#/import'
    case 'project':
      return `#/project/${r.id}`
    case 'new':
      if (r.machine) return `#/new-machine/${r.machine}`
      return r.project ? `#/new/${encodeURIComponent(r.project)}` : '#/new'
    case 'pair':
      return `#/pair/${r.code}`
  }
}
