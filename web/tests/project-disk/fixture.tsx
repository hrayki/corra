import '../../src/index.css'
import { render } from 'solid-js/web'
import { ProjectPage } from '../../src/ui/ProjectPage'
import { setState } from '../../src/lib/state'
import type { Project } from '../../src/proto/Project'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'

const provider: ProviderInfo = {
  name: 'agent37',
  label: 'Agent37',
  about: '',
  creates_machines: true,
  credentials: [],
  connected: true,
  sleep_keeps_machine: true,
  kinds: [
    {
      name: 'performance',
      label: 'Performance',
      about: 'Held cores for sustained CPU work.',
      sleeps: 'Stopped.',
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
}

const project: Project = {
  id: '11111111-1111-4111-8111-111111111111',
  name: 'performance build',
  repos: [],
  provider: 'agent37',
  kind: 'performance',
  size: '8x64',
  disk_gb: 80,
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

setState({
  hubLoaded: true,
  hubSynced: true,
  conn: 'open',
  providers: [provider],
  projects: { [project.id]: project },
  machines: {},
  threads: {},
})

render(
  () => (
    <div class="flex h-screen w-screen">
      <main class="min-h-0 min-w-0 flex-1">
        <ProjectPage id={project.id} />
      </main>
    </div>
  ),
  document.getElementById('root')!,
)
