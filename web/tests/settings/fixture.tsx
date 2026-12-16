import '../../src/index.css'
import { lazy } from 'solid-js'
import { render } from 'solid-js/web'
import { LazyPane } from '../../src/ui/controls'
import { setState } from '../../src/lib/state'

const Settings = lazy(() => import('../../src/ui/Settings').then((m) => ({ default: m.Settings })))

setState({ hubLoaded: true, conn: 'open' })

render(
  () => (
    <LazyPane what="Settings">
      <Settings />
    </LazyPane>
  ),
  document.getElementById('root')!,
)
