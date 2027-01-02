import { createSignal, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import { hung } from '../lib/popover'
import { boxNow, type Spot } from '../lib/spot'
import { popup } from './modal'

export function Popup(props: {
  label: string
  at: Spot
  width: number
  align?: 'start' | 'end'
  role?: 'dialog' | 'alertdialog'
  class?: string
  safe?: boolean
  close: () => void
  children: JSX.Element
}) {
  const at = props.at
  const place = () => hung(boxNow(at), props.width, props.align ?? 'start')
  const [style, setStyle] = createSignal(place())
  const again = () => setStyle(place())
  window.addEventListener('resize', again)
  onCleanup(() => window.removeEventListener('resize', again))
  return (
    <Portal>
      <div class="fixed inset-0 z-40" onClick={() => props.close()} />
      <div
        ref={popup}
        role={props.role ?? 'dialog'}
        tabindex="-1"
        aria-label={props.label}
        data-ui="dialog"
        data-safe={props.safe ? '' : undefined}
        style={style()}
        class={`z-50 overflow-y-auto rounded-xl border border-line text-[13px] shadow-[var(--shadow)] outline-none ${props.class ?? ''}`}
      >
        {props.children}
      </div>
    </Portal>
  )
}
