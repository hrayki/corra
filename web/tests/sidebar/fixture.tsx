import '../../src/index.css'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
import { RenameDialog } from '../../src/ui/RenameDialog'
import { ContextMenuHost } from '../../src/ui/menus'
import { setState } from '../../src/lib/state'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const project = (n: number): Project => ({
  id: `p${n}`,
  name: `project ${n}`,
  repos: [],
  provider: 'modal',
  size: '',
  settings: {},
  rules: '',
  script: '',
  env: [],
  trusted: false,
  created_at: 0,
})

const thread = (p: number, n: number): Thread => ({
  id: `${p}0${n}`,
  project: `p${p}`,
  title: `thread ${n} in project ${p}`,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: p * 10 + n,
  updated_at: p * 10 + n,
  nested: false,
})

const projects = [1, 2, 3, 4, 5, 6].map(project)
const threads = projects.flatMap((_, p) => [1, 2, 3].map((n) => thread(p + 1, n)))
setState({
  hubLoaded: true,
  projects: Object.fromEntries(projects.map((p) => [p.id, p])),
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(
  () => (
    <>
      <Sidebar />
      <ContextMenuHost />
      <RenameDialog />
    </>
  ),
  document.getElementById('root')!,
)

window.addEventListener('add-project', () => {
  const p = project(7)
  setState('projects', p.id, p)
  for (const n of [1, 2, 3]) {
    const t = thread(7, n)
    setState('threads', t.id, t)
  }
})
