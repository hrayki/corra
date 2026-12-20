import '../../src/index.css'
import { render } from 'solid-js/web'
import { SidePanel } from '../../src/ui/Panel'
import { setPanel } from '../../src/lib/panel'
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
const longWorktree = '/home/corra/.corra/worktrees/very-long-worktree-directory-name-'.repeat(4)
const children = Array.from({ length: 100 }, (_, i) =>
  thread(`c${String(i + 1).padStart(3, '0')}`, `Started ${i + 1}`, 1000 + i + 1, {
    started_by: root.id,
    nested: true,
    ...(i === 49 ? { worktree: { branch: 'corra/feature-with-a-very-long-branch-name', path: longWorktree } } : {}),
  }),
)

setState({
  hubLoaded: true,
  conn: 'none',
  projects: { [project.id]: project },
  threads: Object.fromEntries([root, ...children].map((t) => [t.id, t])),
})
setPanel({ kind: 'threads' })

window.addEventListener('wait-thread', (e) => {
  if (e instanceof CustomEvent && typeof e.detail === 'string') {
    const status: ThreadStatus = 'waiting'
    setState('threads', e.detail, 'status', status)
  }
})

render(
  () => (
    <div class="flex h-screen w-full">
      <SidePanel thread={root.id} />
    </div>
  ),
  document.getElementById('root')!,
)
