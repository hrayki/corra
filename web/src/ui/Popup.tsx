import type { JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import { popup } from './modal'

export function Popup(props: {
  label: string
  style: JSX.CSSProperties
  class?: string
  safe?: boolean
  close: () => void
  children: JSX.Element
}) {
  return (
    <Portal>
      <div class="fixed inset-0 z-40" onClick={() => props.close()} />
      <div
        ref={popup}
        role="dialog"
        tabindex="-1"
        aria-label={props.label}
        data-ui="dialog"
        data-safe={props.safe ? '' : undefined}
        style={props.style}
        class={`z-50 overflow-y-auto rounded-xl border border-line text-[13px] shadow-[var(--shadow)] outline-none ${props.class ?? ''}`}
      >
        {props.children}
      </div>
    </Portal>
  )
}
