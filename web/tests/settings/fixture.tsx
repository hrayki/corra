import '../../src/index.css'
import { lazy } from 'solid-js'
import { render } from 'solid-js/web'
import { LazyPane } from '../../src/ui/controls'
import { setState } from '../../src/lib/state'

const Settings = lazy(() => import('../../src/ui/Settings').then((m) => ({ default: m.Settings })))

const offline = new URLSearchParams(location.search).has('offline')

setState({
  hubLoaded: !offline,
  hubFailed: offline,
  offline,
  conn: offline ? 'closed' : 'open',
  local: {
    connected: offline,
    unsynced: 0,
    hubUrl: offline ? 'https://hub.test' : '',
    machine: null,
    project: null,
    threads: {},
  },
})

render(
  () => (
    <LazyPane what="Settings">
      <Settings />
    </LazyPane>
  ),
  document.getElementById('root')!,
)
