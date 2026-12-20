import '../../src/index.css'
import { Show } from 'solid-js'
import { render } from 'solid-js/web'
import { SidePanel } from '../../src/ui/Panel'
import { panel, setPanel } from '../../src/lib/panel'
import { setState } from '../../src/lib/state'
import type { Machine } from '../../src/proto/Machine'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const machine: Machine = {
  id: 'm1',
  name: 'laptop',
  provider: 'existing',
  status: 'connected',
  size: '',
  created_at: 0,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
}

const project: Project = {
  id: 'p1',
  name: 'project',
  repos: [],
  provider: 'existing',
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

const thread = (id: string, title: string, extra: Partial<Thread> = {}): Thread => ({
  id,
  project: project.id,
  title,
  agent: 'claude',
  machine: machine.id,
  cwd: '/work/app',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 1,
  updated_at: 1,
  nested: false,
  ...extra,
})

const root = thread('t1', 'Root')
const child = thread('t2', 'Started from root', { started_by: root.id, nested: true })

setState({
  hubLoaded: true,
  conn: 'none',
  projects: { [project.id]: project },
  machines: { [machine.id]: machine },
  threads: { [root.id]: root, [child.id]: child },
})
setPanel({ kind: 'threads' })

render(
  () => (
    <Show when={panel()}>
      <div class="flex h-screen w-full">
        <SidePanel thread={root.id} />
      </div>
    </Show>
  ),
  document.getElementById('root')!,
)
