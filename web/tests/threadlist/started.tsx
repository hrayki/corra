import '../../src/index.css'
import { render } from 'solid-js/web'
import { StartedPanel } from '../../src/ui/panel/StartedPanel'
import { startedBy } from '../../src/lib/nested'
import { setState, state } from '../../src/lib/state'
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
  thread('f000', 1000, { title: 'Parent thread' }),
  ...range(40).map((i) =>
    thread(`c${String(i).padStart(3, '0')}`, 1000 + i, { title: `Nested child ${i}`, started_by: 'f000', nested: true }),
  ),
]

setState({
  hubLoaded: true,
  projects: { [project.id]: project },
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(
  () => (
    <div class="overflow-y-auto" style={{ height: '480px', width: '420px' }}>
      <StartedPanel parent="f000" threads={startedBy(Object.values(state.threads), 'f000')} />
    </div>
  ),
  document.getElementById('root')!,
)
