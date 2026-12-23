import { Show, type JSX } from 'solid-js'
import ExternalLink from 'lucide-solid/icons/external-link'
import PanelRight from 'lucide-solid/icons/panel-right'
import { desktop } from '../lib/bridge'
import { totals } from '../lib/changes'
import { poppedOut } from '../lib/layout'
import { lastTab, panel, setPanel } from '../lib/panel'
import { IconBtn } from './controls'

let takesFocus = false

export function PanelToggle(props: { children?: JSX.Element }) {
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
      class="flex h-[26px] shrink-0 items-center gap-2 rounded-md px-1.5 text-mute hover:bg-ink/5 hover:text-ink max-md:h-11 max-md:px-3.5"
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

export function Changed(props: { thread: string }) {
  const t = () => totals(props.thread)
  return (
    <Show when={t().files > 0}>
      <span class="num font-mono text-[12px] whitespace-nowrap">
        <span class="text-ok">+{t().added}</span> <span class="text-bad">−{t().removed}</span>
      </span>
    </Show>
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
