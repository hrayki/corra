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

const lab = (id: string, name: string, status: Machine['status'], kind?: string): Machine => ({
  ...laptop,
  id,
  name,
  kind,
  status,
})

const mode = new URLSearchParams(location.search).get('machines')
const machines = !mode
  ? { [laptop.id]: laptop }
  : {
      'm-phone': lab('m-phone', 'Android phone', 'connected', 'android'),
      ...(mode !== 'phone' ? { 'm-offline': lab('m-offline', 'Offline laptop', 'offline') } : {}),
      ...(mode === 'online' ? { 'm-online': lab('m-online', 'Online laptop', 'connected') } : {}),
    }

setState({ hubLoaded: true, machines })

render(() => (mode ? <ImportSession /> : <ImportSession machine={laptop.id} />), document.getElementById('root')!)
