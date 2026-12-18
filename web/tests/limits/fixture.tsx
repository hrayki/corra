import '../../src/index.css'
import { createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { LimitPicker } from '../../src/ui/ProjectForm'

declare global {
  interface Window {
    pickedSizes: string[]
  }
}

window.pickedSizes = []
const [size, setSize] = createSignal('4x8')

render(
  () => (
    <div class="p-6">
      <LimitPicker
        limits={{
          cpus: [2, 4, 8],
          memory_gb: [4, 8, 16, 32, 64],
          sizes: ['2x4', '2x8', '4x8', '4x16', '4x32', '8x32', '8x64'],
        }}
        size={size()}
        onChange={(next) => {
          window.pickedSizes.push(next)
          setSize(next)
        }}
      />
    </div>
  ),
  document.getElementById('root')!,
)
