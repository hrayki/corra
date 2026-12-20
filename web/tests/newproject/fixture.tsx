import '../../src/index.css'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { NewProject } from '../../src/ui/NewProject'
import type { Machine } from '../../src/proto/Machine'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'

const provider = (p: Pick<ProviderInfo, 'name' | 'label' | 'kinds'> & { creates_machines?: boolean }): ProviderInfo => ({
  ...p,
  about: '',
  creates_machines: p.creates_machines ?? true,
  credentials: [],
  connected: true,
  sleep_keeps_machine: false,
})

const providers = [
  provider({
    name: 'modal',
    label: 'Modal',
    kinds: [
      {
        name: 'vm',
        label: 'VM',
        about: '',
        sleeps: '',
        limits: { cpus: [1, 2, 4, 8, 16, 32], memory_gb: [2, 4, 8, 16, 32, 64] },
      },
      {
        name: 'container',
        label: 'Container',
        about: '',
        sleeps: '',
        limits: { cpus: [1, 2, 4, 8, 16, 32], memory_gb: [2, 4, 8, 16, 32, 64] },
      },
    ],
  }),
  provider({
    name: 'agent37',
    label: 'Agent37',
    kinds: [
      {
        name: 'vm',
        label: 'VM',
        about: '',
        sleeps: '',
        limits: {
          cpus: [2, 4, 8],
          memory_gb: [4, 8, 16, 32, 64],
          sizes: ['2x4', '2x8', '4x8', '4x16', '4x32', '8x32', '8x64'],
        },
      },
      {
        name: 'container',
        label: 'Container',
        about: '',
        sleeps: '',
        limits: {
          cpus: [2, 4, 8],
          memory_gb: [4, 8, 16, 32, 64],
          sizes: ['2x4', '4x8', '4x16', '4x32'],
        },
      },
    ],
  }),
]

const lab = (id: string, name: string, status: Machine['status'], kind?: string): Machine => ({
  id,
  name,
  provider: 'existing',
  kind,
  status,
  size: '',
  created_at: 0,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
})

const mode = new URLSearchParams(location.search).get('machines')
const machines = !mode
  ? {}
  : {
      'm-phone': lab('m-phone', 'Android phone', 'connected', 'android'),
      ...(mode !== 'phone' ? { 'm-offline': lab('m-offline', 'Offline laptop', 'offline') } : {}),
      ...(mode === 'online' ? { 'm-online': lab('m-online', 'Online laptop', 'connected') } : {}),
    }

setState({
  hubLoaded: true,
  hubSynced: true,
  conn: 'open',
  providers: mode ? [provider({ name: 'existing', label: 'Paired machine', kinds: [], creates_machines: false })] : providers,
  projects: {},
  machines,
  threads: {},
})

render(
  () => (
    <div class="flex h-screen">
      <main class="flex min-w-0 flex-1 flex-col">
        <NewProject />
      </main>
    </div>
  ),
  document.getElementById('root')!,
)
