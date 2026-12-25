import { Show } from 'solid-js'
import ExternalLink from '~glyph/arrow-square-out'
import PanelRight from '~glyph/sidebar-simple'
import { desktop } from '../lib/bridge'
import { poppedOut } from '../lib/layout'
import { lastTab, panel, setPanel } from '../lib/panel'
import { IconBtn } from './controls'

let takesFocus = false

export function PanelToggle() {
  const label = () => (panel() ? 'Close panel' : 'Changes, files and terminal')
  return (
    <button
      data-ui="button"
      type="button"
      ref={(el) => {
        if (!takesFocus) return
        queueMicrotask(() => {
          if (!takesFocus || !el.checkVisibility()) return
          takesFocus = false
          el.focus({ preventScroll: true })
        })
      }}
      class="relative flex size-8 shrink-0 items-center justify-center rounded-lg text-mute before:absolute before:-inset-y-2.5 before:-right-3 before:-left-1 hover:bg-ink/5 hover:text-ink max-md:size-11 max-md:before:hidden"
      aria-label={label()}
      aria-expanded={!!panel()}
      title={label()}
      onClick={() => {
        takesFocus = true
        setPanel(panel() ? null : lastTab())
      }}
    >
      <PanelRight size={19} class="-scale-x-100" />
    </button>
  )
}

export function PopOut(props: { thread: string }) {
  return (
    <Show when={poppedOut() ? null : desktop()}>
      {(d) => (
        <IconBtn label="Open thread in a new window" class="max-md:hidden" onClick={() => void d().windows.popOutThread(props.thread)}>
          <ExternalLink size={15} />
        </IconBtn>
      )}
    </Show>
  )
}
