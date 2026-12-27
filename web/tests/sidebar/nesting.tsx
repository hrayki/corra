import '../../src/index.css'
import { produce } from 'solid-js/store'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
import { setState } from '../../src/lib/state'
import { blankHarness } from '../../src/lib/harness'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const project: Project = {
  id: 'p1',
  name: 'project 1',
  repos: [],
  provider: 'modal',
  size: '',
  settings: {},
  rules: '',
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

const under = (id: string, parent: string, created: number, extra: Partial<Thread> = {}) =>
  thread(id, created, { started_by: parent, nested: true, started_in: 'turn-2', ...extra })

const threads = [
  thread('lead', 300, { title: 'Lead' }),
  under('old-helper', 'lead', 301, { title: 'Old helper', started_in: 'turn-1', settled_at: 500 }),
  under('reads', 'lead', 302, { title: 'Reads', status: 'running' }),
  under('writes', 'lead', 303, { title: 'Writes', status: 'running' }),
  under('rests', 'lead', 304, { title: 'Rests' }),
  thread('settled-lead', 200, { title: 'Settled lead', settled_at: 400 }),
  under('works-on', 'settled-lead', 201, { title: 'Works on', status: 'running' }),
  thread('plain', 100, { title: 'Plain' }),
]

setState({
  hubLoaded: true,
  harnesses: [{ ...blankHarness('claude'), name: 'Claude Code', supports_usage: true }],
  usage: {
    claude: {
      agent: 'claude',
      updated_at: Date.now(),
      windows: [{ key: 'week', label: 'Week', used_pct: 40, blocked: false }],
      refreshable: false,
      complete: true,
    },
  },
  projects: { [project.id]: project },
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(() => <Sidebar />, document.getElementById('root')!)

window.addEventListener('change-thread', (e) => {
  if (!(e instanceof CustomEvent)) return
  const { id, change } = e.detail
  setState(produce((s) => void (s.threads[id] = { ...s.threads[id]!, ...change })))
})
