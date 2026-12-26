import '../../src/index.css'
import { render } from 'solid-js/web'
import { reconcile } from 'solid-js/store'
import { OutsideCard } from '../../src/ui/OutsideCard'
import { ThreadsOutside } from '../../src/ui/settings/ThreadsOutside'
import { setState, state } from '../../src/lib/state'
import type { Machine } from '../../src/proto/Machine'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'
import type { Outside } from '../../src/proto/Outside'

declare global {
  interface Window {
    outside(o: Outside): void
  }
}

const laptop: Machine = {
  id: 'aa01',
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

window.outside = (o) => setState('machines', laptop.id, reconcile({ ...laptop, outside: o }))

const computer: ProviderInfo = {
  name: 'existing',
  label: 'Your computer',
  about: '',
  credentials: [],
  connected: true,
  creates_machines: false,
  kinds: [],
  billed: '',
  changes: '',
  kinds_share_disk: false,
}

setState({ hubLoaded: true, conn: 'open', providers: [computer], machines: { [laptop.id]: laptop } })

render(
  () => (
    <>
      <OutsideCard />
      <ThreadsOutside m={state.machines[laptop.id]} />
    </>
  ),
  document.getElementById('root')!,
)
