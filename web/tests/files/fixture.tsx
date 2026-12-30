import '../../src/index.css'
import { render } from 'solid-js/web'
import { FilesPanel } from '../../src/ui/panel/FilesPanel'
import { hubOrigin } from '../../src/lib/auth'
import { cacheScope, deleteCachedThread } from '../../src/lib/cache'
import { setState } from '../../src/lib/state'
import { setPanel } from '../../src/lib/panel'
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

const thread: Thread = {
  id: 't1',
  project: project.id,
  title: 'Preview files',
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
  projects: { [project.id]: project },
  machines: { [machine.id]: machine },
  threads: { [thread.id]: thread },
})

window.sleepMachine = () => setState('machines', machine.id, 'status', 'offline')
window.openInPanel = (path) => setPanel({ kind: 'files', path })
window.deleteThread = () => deleteCachedThread(cacheScope(hubOrigin()), thread.id)

setPanel({ kind: 'files', path: location.search === '?slow' ? undefined : 'big.txt' })

render(
  () => (
    <div class="h-screen w-screen">
      <FilesPanel thread={thread.id} />
    </div>
  ),
  document.getElementById('root')!,
)

declare global {
  interface Window {
    sleepMachine: () => void
    openInPanel: (path: string) => void
    deleteThread: () => Promise<void>
  }
}
