export type Route =
  | { kind: 'home' }
  | { kind: 'new'; project?: string }
  | { kind: 'new-project' }
  | { kind: 'import'; machine?: string }
  | { kind: 'project'; id: string }
  | { kind: 'thread'; id: string }
  | { kind: 'settings'; page?: string; skill?: string; file?: string; pair?: boolean }
  | { kind: 'usage' }
  | { kind: 'agents' }
  | { kind: 'pair'; code: string }

export function parse(h: string): Route {
  let m = h.match(/^#\/t\/([0-9a-f-]+)/)
  if (m) return { kind: 'thread', id: m[1] }
  m = h.match(/^#\/settings(?:\/([a-z-]+))?(?:\?([^#]*))?/)
  if (m) {
    const params = new URLSearchParams(m[2] ?? '')
    const skill = params.get('skill') || undefined
    const file = params.get('file') || undefined
    return {
      kind: 'settings',
      ...(m[1] ? { page: m[1] } : {}),
      ...(skill ? { skill } : {}),
      ...(file ? { file } : {}),
      ...(params.has('pair') ? { pair: true } : {}),
    }
  }
  if (h.startsWith('#/new-project')) return { kind: 'new-project' }
  if (h === '#/usage') return { kind: 'usage' }
  if (h === '#/agents') return { kind: 'agents' }
  m = h.match(/^#\/import(?:\/([0-9a-f-]+))?/)
  if (m) return { kind: 'import', machine: m[1] }
  m = h.match(/^#\/project\/([0-9a-f-]+)/)
  if (m) return { kind: 'project', id: m[1] }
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
    case 'settings': {
      const base = r.page ? `#/settings/${r.page}` : '#/settings'
      const params = new URLSearchParams()
      if (r.skill) params.set('skill', r.skill)
      if (r.file) params.set('file', r.file)
      if (r.pair) params.set('pair', '')
      const query = params.toString()
      return query ? `${base}?${query}` : base
    }
    case 'new-project':
      return '#/new-project'
    case 'agents':
      return '#/agents'
    case 'usage':
      return '#/usage'
    case 'import':
      return r.machine ? `#/import/${r.machine}` : '#/import'
    case 'project':
      return `#/project/${r.id}`
    case 'new':
      return r.project ? `#/new/${encodeURIComponent(r.project)}` : '#/new'
    case 'pair':
      return `#/pair/${r.code}`
  }
}
