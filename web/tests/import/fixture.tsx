import '../../src/index.css'
import { render } from 'solid-js/web'
import { ImportSession } from '../../src/ui/ImportSession'
import { setState } from '../../src/lib/state'
import type { Machine } from '../../src/proto/Machine'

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

setState({ hubLoaded: true, machines: { [laptop.id]: laptop } })

render(() => <ImportSession machine={laptop.id} />, document.getElementById('root')!)
