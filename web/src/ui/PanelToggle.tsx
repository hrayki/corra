import type { JSX } from 'solid-js'
import PanelRight from 'lucide-solid/icons/panel-right'
import { lastTab, panel, setPanel } from '../lib/panel'

let takesFocus = false

export function PanelToggle(props: { children?: JSX.Element }) {
  const label = () => (panel() ? 'Close panel' : 'Changes, files and terminal')
  return (
    <button
      data-ui="button"
      type="button"
      ref={(el) => {
        if (!takesFocus) return
        takesFocus = false
        queueMicrotask(() => el.focus({ preventScroll: true }))
      }}
      class="flex h-8 shrink-0 items-center gap-1.5 rounded-lg px-2 text-mute hover:bg-ink/5 hover:text-ink max-md:h-10 max-md:px-3"
      classList={{ 'bg-ink/5 text-ink': !!panel() }}
      aria-label={label()}
      aria-expanded={!!panel()}
      title={label()}
      onClick={() => {
        takesFocus = true
        setPanel(panel() ? null : lastTab())
      }}
    >
      {props.children}
      <PanelRight size={16} />
    </button>
  )
}
