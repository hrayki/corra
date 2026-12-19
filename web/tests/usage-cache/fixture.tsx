import '../../src/index.css'
import { Show, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { Conn } from '../../src/lib/conn'
import { setState } from '../../src/lib/state'
import { useConn } from '../../src/lib/transport'
import { UsagePage } from '../../src/ui/usage/UsagePage'

declare global {
  interface Window {
    usagePage: { leave: () => void; visit: () => void }
  }
}

const [shown, setShown] = createSignal(true)
const wsUrl = () => `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/app`
const conn = new Conn(
  wsUrl,
  () => {},
  () => {
    setState('connection', 'hub')
    setState('conn', 'open')
  },
)
useConn(conn)
setState('connection', 'hub')
setState('hub', 'open')
render(
  () => (
    <Show when={shown()}>
      <UsagePage />
    </Show>
  ),
  document.getElementById('root')!,
)
window.usagePage = {
  leave: () => setShown(false),
  visit: () => setShown(true),
}
