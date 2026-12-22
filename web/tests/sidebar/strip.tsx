import '../../src/index.css'
import { render } from 'solid-js/web'
import { Strip } from '../../src/ui/Strip'
import { setState } from '../../src/lib/state'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const project = (name: string): Project => ({
  id: name,
  name,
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
})

const thread = (id: string, project: string, created: number, extra: Partial<Thread> = {}): Thread => ({
  id,
  project,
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

const names = ['ab', 'abcd', ...Array.from({ length: 10 }, (_, i) => `filler ${i + 1}`), 'last']
const threads = [
  thread('quiet', 'ab', 900),
  thread('settled', 'ab', 950, { settled_at: 960, status: 'waiting' }),
  thread('lead', 'abcd', 800),
  thread('helper asks', 'abcd', 801, { started_by: 'lead', nested: true, status: 'waiting' }),
  thread('helper rests', 'abcd', 802, { started_by: 'lead', nested: true }),
  ...Array.from({ length: 10 }, (_, i) => thread(`f${i}`, `filler ${i + 1}`, 700 - i)),
  ...Array.from({ length: 30 }, (_, i) => thread(`l${i}`, 'last', 100 + i)),
]

setState({
  hubLoaded: true,
  projects: Object.fromEntries(names.map((n) => [n, project(n)])),
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(() => <Strip />, document.getElementById('root')!)
