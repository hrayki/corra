import '../../src/index.css'
import { createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { LimitPicker } from '../../src/ui/ProjectForm'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'

declare global {
  interface Window {
    pickedSizes: string[]
    pickedDisks: number[]
  }
}

const provider = (name: string, billed: string): ProviderInfo => ({
  name,
  label: name,
  about: '',
  creates_machines: true,
  credentials: [],
  kinds: [],
  connected: true,
  billed,
  changes: '',
})

setState('providers', [provider('modal', 'Billed for what it uses.'), provider('agent37', 'Billed for its size while awake.')])

window.pickedSizes = []
window.pickedDisks = []
const [size, setSize] = createSignal('4x8')
const [disk, setDisk] = createSignal<number | undefined>(undefined)

const range = (shape: string, max_gb: number) => ({ size: shape, min_gb: 2, max_gb, default_gb: 40 })

render(
  () => (
    <div class="p-6">
      <LimitPicker
        limits={{
          cpus: [2, 4, 8],
          memory_gb: [4, 8, 16, 32, 64],
          sizes: ['2x4', '2x8', '4x8', '4x16', '4x32', '8x32', '8x64'],
          disk_shapes: [
            range('2x4', 60),
            range('2x8', 100),
            range('4x8', 100),
            range('4x16', 100),
            range('4x32', 100),
            range('8x32', 100),
            range('8x64', 100),
          ],
        }}
        size={size()}
        provider="agent37"
        diskGb={disk()}
        onChange={(next) => {
          window.pickedSizes.push(next)
          setSize(next)
        }}
        onDiskChange={(next) => {
          window.pickedDisks.push(next)
          setDisk(next)
        }}
      />
    </div>
  ),
  document.getElementById('root')!,
)
