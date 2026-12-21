import '../../src/index.css'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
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

const threads = [
  thread('open-parent', 100, { title: 'Open parent' }),
  thread('open-child', 101, { title: 'Open child', started_by: 'open-parent', nested: true, status: 'error' }),
  thread('settled-child', 102, {
    title: 'Settled child of open',
    started_by: 'open-parent',
    nested: true,
    status: 'waiting',
    settled_at: 500,
  }),
  thread('settled-parent', 200, { title: 'Settled parent', settled_at: 400 }),
  thread('settled-under-settled', 201, {
    title: 'Settled child of settled',
    started_by: 'settled-parent',
    nested: true,
    settled_at: 410,
  }),
  thread('open-under-settled', 202, {
    title: 'Open child of settled',
    started_by: 'settled-parent',
    nested: true,
    status: 'waiting',
  }),
  thread('plain-open', 300, { title: 'Plain open' }),
  ...(new URLSearchParams(location.search).has('family')
    ? [
        thread('a1', 400, { title: 'Lead' }),
        thread('c1', 401, { title: 'First helper', started_by: 'a1', nested: true }),
        thread('c2', 402, { title: 'Second helper', started_by: 'a1', nested: true }),
      ]
    : []),
]

setState({
  hubLoaded: true,
  projects: { [project.id]: project },
  threads: Object.fromEntries(threads.map((t) => [t.id, t])),
})

render(() => <Sidebar />, document.getElementById('root')!)

const setSettled = (e: Event, at: number | undefined) => {
  if (e instanceof CustomEvent && typeof e.detail === 'string') setState('threads', e.detail, 'settled_at', at)
}

window.addEventListener('settle-thread', (e) => setSettled(e, 600))
window.addEventListener('reopen-thread', (e) => setSettled(e, undefined))
