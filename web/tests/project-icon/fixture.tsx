import '../../src/index.css'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
import { ProjectPage } from '../../src/ui/ProjectPage'
import { syncDeviceToken } from '../../src/lib/auth'
import { setState } from '../../src/lib/state'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const project: Project = {
  id: '11111111-1111-4111-8111-111111111111',
  name: 'project one',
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

const thread: Thread = {
  id: '22222222-2222-4222-8222-222222222222',
  project: project.id,
  title: 'icon work',
  agent: 'claude',
  cwd: '~',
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
  hubSynced: true,
  conn: 'open',
  projects: { [project.id]: project },
  threads: { [thread.id]: thread },
})

window.setHubConnection = (open: boolean) => setState({ conn: open ? 'open' : 'closed' })
window.syncAuth = syncDeviceToken

render(
  () => (
    <div class="flex h-screen w-screen">
      <div class="h-full w-64 shrink-0 border-r border-line">
        <Sidebar />
      </div>
      <main class="min-h-0 min-w-0 flex-1">
        <ProjectPage id={project.id} />
      </main>
    </div>
  ),
  document.getElementById('root')!,
)
