import '../../src/index.css'
import { lazy } from 'solid-js'
import { render } from 'solid-js/web'
import { LazyPane } from '../../src/ui/controls'
import { setState } from '../../src/lib/state'
import { initialSettings } from './transport'

const Settings = lazy(() => import('../../src/ui/Settings').then((m) => ({ default: m.Settings })))

setState({ hubLoaded: true, conn: 'open', settings: initialSettings(), harnesses: [] })

render(
  () => (
    <div class="flex h-full flex-col">
      <LazyPane what="Settings">
        <Settings />
      </LazyPane>
    </div>
  ),
  document.getElementById('root')!,
)
