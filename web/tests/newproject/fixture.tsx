import '../../src/index.css'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { NewProject } from '../../src/ui/NewProject'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'

const provider = (p: Pick<ProviderInfo, 'name' | 'label' | 'kinds'>): ProviderInfo => ({
  ...p,
  about: '',
  creates_machines: true,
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
          disk: {
            min_gb: 2,
            max_gb: 100,
            default_gb: 40,
            sizes: [
              { size: '2x4', min_gb: 2, max_gb: 60, default_gb: 40 },
              { size: '2x8', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '4x8', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '4x16', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '4x32', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '8x32', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '8x64', min_gb: 2, max_gb: 100, default_gb: 40 },
            ],
          },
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
          disk: {
            min_gb: 2,
            max_gb: 80,
            default_gb: 40,
            sizes: [
              { size: '2x4', min_gb: 2, max_gb: 12, default_gb: 12 },
              { size: '4x8', min_gb: 2, max_gb: 20, default_gb: 20 },
              { size: '4x16', min_gb: 2, max_gb: 40, default_gb: 40 },
              { size: '4x32', min_gb: 2, max_gb: 80, default_gb: 40 },
            ],
          },
        },
      },
      {
        name: 'performance',
        label: 'Performance',
        about: '',
        sleeps: '',
        limits: {
          cpus: [2, 4, 8],
          memory_gb: [4, 8, 16, 32, 64],
          sizes: ['2x4', '4x8', '4x16', '4x32', '8x64'],
          disk: {
            min_gb: 2,
            max_gb: 100,
            default_gb: 40,
            sizes: [
              { size: '2x4', min_gb: 2, max_gb: 60, default_gb: 40 },
              { size: '4x8', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '4x16', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '4x32', min_gb: 2, max_gb: 100, default_gb: 40 },
              { size: '8x64', min_gb: 2, max_gb: 100, default_gb: 40 },
            ],
          },
        },
      },
    ],
  }),
]

setState({
  hubLoaded: true,
  hubSynced: true,
  conn: 'open',
  providers,
  projects: {},
  machines: {},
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
