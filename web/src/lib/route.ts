import { createSignal } from 'solid-js'

export type Route =
  | { kind: 'home' }
  | { kind: 'new'; project?: string; machine?: string }
  | { kind: 'new-project' }
  | { kind: 'import'; machine?: string }
  | { kind: 'project'; id: string }
  | { kind: 'thread'; id: string }
  | { kind: 'settings'; page?: string }
  | { kind: 'usage' }

function read(): Route {
  const h = location.hash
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
  return { kind: 'home' }
}

const [route, setRoute] = createSignal<Route>(read())
window.addEventListener('hashchange', () => setRoute(read()))
export { route }
