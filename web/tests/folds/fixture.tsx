import '../../src/index.css'
import { onCleanup } from 'solid-js'
import { render } from 'solid-js/web'
import { ThreadPane } from '../../src/ui/ThreadPane'
import { Conn } from '../../src/lib/conn'
import { receiveFeed, resubscribe } from '../../src/lib/feed'
import { setState } from '../../src/lib/state'
import { useConn } from '../../src/lib/transport'
import type { HubToApp } from '../../src/proto/HubToApp'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const project: Project = {
  id: 'p',
  name: 'project',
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

const makeThread = (id: string, title: string, status: Thread['status']): Thread => ({
  id,
  project: 'p',
  title,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status,
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 0,
  updated_at: 0,
  nested: false,
})

setState({
  hubLoaded: true,
  conn: 'none',
  projects: { p: project },
  threads: { a: makeThread('a', 'Completed fold', 'idle'), b: makeThread('b', 'Running fold', 'running') },
  views: {},
  earlier: {},
})

function Fixture() {
  const id = location.hash.slice(1) || 'a'
  const wsUrl = () => `${location.origin.replace(/^http/, 'ws')}/app?client=web&mobile=0`
  const conn = new Conn(
    wsUrl,
    (m: HubToApp) => {
      if (m.t === 'events' || m.t === 'window' || m.t === 'reset') receiveFeed(m)
    },
    () => {
      setState('conn', 'open')
      resubscribe(() => true)
    },
  )
  useConn(conn)
  onCleanup(() => conn.close())
  return (
    <div class="flex h-[720px] w-[900px] flex-col">
      <ThreadPane id={id} />
    </div>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
