import '../../src/index.css'
import { render } from 'solid-js/web'
import { ProjectPage } from '../../src/ui/ProjectPage'
import { setState } from '../../src/lib/state'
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
const threads = range(40).map((i) => thread(`a${String(i).padStart(3, '0')}`, 1000 + i, { title: `Plain thread ${i}` }))

setState({
  hubLoaded: true,
  conn: 'none',
  projects: { [project.id]: project },
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(
  () => (
    <div class="flex h-full flex-col">
      <ProjectPage id="p1" />
    </div>
  ),
  document.getElementById('root')!,
)
