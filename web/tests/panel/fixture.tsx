import '../../src/index.css'
import { Show } from 'solid-js'
import { produce } from 'solid-js/store'
import { render } from 'solid-js/web'
import { SidePanel } from '../../src/ui/Panel'
import { panel, setPanel } from '../../src/lib/panel'
import { offeredAt } from '../../src/ui/rightclick'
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
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 0,
}

const root: Thread = {
  id: 't1',
  project: project.id,
  title: 'Root',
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
}

setState({
  hubLoaded: true,
  conn: 'open',
  projects: { [project.id]: project },
  machines: { [machine.id]: machine },
  threads: { [root.id]: root },
})
setPanel({ kind: 'threads' })

declare global {
  interface Window {
    machineIs: (status: Machine['status']) => void
    snapshotAgain: () => void
    copyFrom: (selector: string) => void
  }
}
window.machineIs = (status) => setState('machines', machine.id, 'status', status)
window.snapshotAgain = () => setState(produce((s) => void (s.machines = { [machine.id]: { ...machine } })))
window.copyFrom = (selector) => {
  const item = offeredAt(document.querySelector(selector)!)[0]
  if (typeof item === 'object' && 'onSelect' in item) item.onSelect?.()
}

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
