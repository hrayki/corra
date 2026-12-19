import '../../src/index.css'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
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

const thread = (id: string, created: number, extra: Partial<Thread> = {}): Thread => ({
  id,
  project: project.id,
  title: id,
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

const range = (n: number) => Array.from({ length: n }, (_, i) => i + 1)

const threads = [
  thread('f000', 3000, { title: 'Parent thread' }),
  ...range(40).map((i) =>
    thread(`c${String(i).padStart(3, '0')}`, 1000 + i, { title: `Nested child ${i}`, started_by: 'f000', nested: true }),
  ),
  ...range(40).map((i) => thread(`a${String(i).padStart(3, '0')}`, 2000 + i, { title: `Plain thread ${i}` })),
  ...range(30).map((i) => thread(`b${String(i).padStart(3, '0')}`, 4000 + i, { title: `Pinned thread ${i}`, pinned_at: 5000 + i })),
  ...range(30).map((i) => thread(`d${String(i).padStart(3, '0')}`, 5000 + i, { title: `Settled thread ${i}`, settled_at: 6000 + i })),
]

setState({
  hubLoaded: true,
  projects: { [project.id]: project },
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(() => <Sidebar />, document.getElementById('root')!)

window.addEventListener('set-status', (e) => {
  if (!(e instanceof CustomEvent) || typeof e.detail !== 'string') return
  const [id, status] = e.detail.split(':')
  if (id && status) setState('threads', id, 'status', status as ThreadStatus)
})
