import { Show, type JSX } from 'solid-js'
import ExternalLink from 'lucide-solid/icons/external-link'
import PanelRight from 'lucide-solid/icons/panel-right'
import { desktop } from '../lib/bridge'
import { poppedOut } from '../lib/layout'
import { besideChat, lastTab, panel, setPanel } from '../lib/panel'
import type { ThreadFacts } from '../lib/threadFacts'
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

export function Changed(props: { facts: ThreadFacts }) {
  const t = () => props.facts.changed()
  return (
    <Show when={t().files > 0}>
      <span class="num font-mono text-[11.5px] text-ok">+{t().added}</span>
      <span class="num font-mono text-[11.5px] text-bad">−{t().removed}</span>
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

export function PanelCorner(props: { thread: string }) {
  return (
    <Show when={!panel()}>
      <div class="absolute top-[9.5px] right-3 z-20 flex">
        <Show when={besideChat().sides === 'full'}>
          <PopOut thread={props.thread} />
        </Show>
        <PanelToggle />
      </div>
    </Show>
  )
}
