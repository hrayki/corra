import '../../src/index.css'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
import { ContextMenuHost } from '../../src/ui/menus'
import { setState } from '../../src/lib/state'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'
import type { ThreadStatus } from '../../src/proto/ThreadStatus'

const project: Project = {
  id: 'p1',
  name: 'project 1',
  repos: [],
  provider: 'modal',
  size: '',
  settings: {},
  rules: '',
  tools: [],
  packages: [],
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 0,
}

const thread = (id: string, title: string, created: number, extra: Partial<Thread> = {}): Thread => ({
  id,
  project: project.id,
  title,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: created,
  updated_at: created,
  nested: false,
  ...extra,
})

const root = thread('aaaa', 'Root', 100000)
const children = Array.from({ length: 100 }, (_, i) =>
  thread(`c${String(i + 1).padStart(3, '0')}`, `Child ${i + 1}`, 1000 + i + 1, {
    started_by: root.id,
    nested: true,
  }),
)
const others = Array.from({ length: 120 }, (_, i) => thread(`d${String(i + 1).padStart(3, '0')}`, `Other ${i + 1}`, 50000 - i))
const settled = Array.from({ length: 80 }, (_, i) =>
  thread(`e${String(i + 1).padStart(3, '0')}`, `Settled ${i + 1}`, 100 + i, { settled_at: 1000 + i }),
)
const all = [root, ...children, ...others, ...settled]

setState({
  hubLoaded: true,
  projects: { [project.id]: project },
  threads: Object.fromEntries(all.map((t) => [t.id, t])),
})

const idOf = (e: Event) => (e instanceof CustomEvent && typeof e.detail === 'string' ? e.detail : undefined)
const setStatus = (id: string, status: ThreadStatus) => setState('threads', id, 'status', status)

window.addEventListener('pin-thread', (e) => {
  const id = idOf(e)
  if (id) setState('threads', id, 'pinned_at', 9000)
})
window.addEventListener('unpin-thread', (e) => {
  const id = idOf(e)
  if (id) setState('threads', id, 'pinned_at', undefined)
})
window.addEventListener('wait-thread', (e) => {
  const id = idOf(e)
  if (id) setStatus(id, 'waiting')
})
window.addEventListener('idle-thread', (e) => {
  const id = idOf(e)
  if (id) setStatus(id, 'idle')
})
window.addEventListener('work-thread', (e) => {
  const id = idOf(e)
  if (!id) return
  setStatus(id, 'idle')
  setState('working', id, { agents: 1, commands: 0 })
})

window.addEventListener('lose-hub', (e) => {
  const linked = idOf(e) === 'linked'
  setState({
    hub: 'open',
    hubUpdate: { version: '9.9.9', changes: 'https://example.com' },
    connection: linked ? 'runner-linked' : 'hub',
    conn: linked ? 'open' : 'closed',
    connDown: !linked,
  })
  setState('local', { connected: linked, hubConnected: false, unsynced: 3 })
})

render(
  () => (
    <>
      <ContextMenuHost />
      <Sidebar />
    </>
  ),
  document.getElementById('root')!,
)
