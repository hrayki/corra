import { Show, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import type { Spot } from '../lib/spot'
import { Popup } from './Popup'
import { modal } from './modal'

const WIDTH = 384
const phone = matchMedia('(max-width: 767px)')

export function Dialog(props: {
  label: string
  role?: 'dialog' | 'alertdialog'
  at: Spot | undefined
  close: () => void
  children: JSX.Element
}) {
  return (
    <Show
      when={!phone.matches && props.at}
      fallback={
        <Portal>
          <div class="fixed inset-0 z-50 flex items-center justify-center bg-scrim p-4 backdrop-blur-[1px]" onClick={() => props.close()}>
            <div
              ref={modal}
              role={props.role ?? 'dialog'}
              aria-label={props.label}
              data-ui="dialog"
              class="flex max-h-full w-full max-w-sm flex-col rounded-2xl border border-line p-4 shadow-[var(--shadow)]"
              onClick={(e) => e.stopPropagation()}
            >
              {props.children}
            </div>
          </div>
        </Portal>
      }
    >
      {(at) => (
        <Popup label={props.label} role={props.role} at={at()} width={WIDTH} class="flex flex-col p-4" close={props.close}>
          {props.children}
        </Popup>
      )}
    </Show>
  )
}
