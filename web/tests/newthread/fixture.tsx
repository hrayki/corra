import '../../src/index.css'
import { createSignal } from 'solid-js'
import { produce } from 'solid-js/store'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { NewThread } from '../../src/ui/NewThread'
import type { Project } from '../../src/proto/Project'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'
import type { Thread } from '../../src/proto/Thread'

type ShortProject = { id: string; name: string; path?: string }
type ShortThread = { id: string; project: string; updated_at?: number }

declare global {
  interface Window {
    newThreadFixture: {
      load: (projects: ShortProject[], threads?: ShortThread[]) => void
      addThread: (thread: ShortThread) => void
      removeProject: (id: string) => void
      open: (project?: string) => void
    }
  }
}

const provider = (p: Pick<ProviderInfo, 'name' | 'label' | 'creates_machines'>): ProviderInfo => ({
  ...p,
  about: '',
  credentials: [],
  kinds: [],
  connected: true,
  sleep_keeps_machine: !p.creates_machines,
})

const project = (p: ShortProject): Project => ({
  id: p.id,
  name: p.name,
  repos: [],
  provider: 'modal',
  size: '4x8',
  settings: {},
  path: p.path,
  rules: '',
  tools: [],
  packages: [],
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 1,
})

const thread = (t: ShortThread): Thread => ({
  id: t.id,
  project: t.project,
  title: t.id,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: t.updated_at ?? 1,
  updated_at: t.updated_at ?? 1,
  nested: false,
})

setState({
  hubLoaded: false,
  conn: 'closed',
  providers: [provider({ name: 'modal', label: 'Modal', creates_machines: true })],
  projects: {},
  machines: {},
  threads: {},
})

const [projectProp, setProjectProp] = createSignal<string | undefined>()

window.newThreadFixture = {
  load(projects, threads = []) {
    setState({
      hubLoaded: true,
      projects: Object.fromEntries(projects.map((p) => [p.id, project(p)])),
      threads: Object.fromEntries(threads.map((t) => [t.id, thread(t)])),
    })
  },
  addThread(t) {
    setState('threads', t.id, thread(t))
  },
  removeProject(id) {
    setState(
      produce((s) => {
        delete s.projects[id]
      }),
    )
  },
  open(name) {
    setProjectProp(name)
  },
}

render(() => <NewThread project={projectProp()} />, document.getElementById('root')!)
