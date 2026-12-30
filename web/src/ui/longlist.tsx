import { Show, createSignal } from 'solid-js'

export function drawnFirst(first: number, step: number, atLeast: () => number = () => 0) {
  const [asked, setAsked] = createSignal(first)
  const room = () => Math.max(asked(), atLeast())
  return { room, more: () => setAsked(room() + step) }
}

export function ShowMore(props: { left: number; what?: string; onMore: () => void; class?: string }) {
  return (
    <Show when={props.left > 0}>
      <button
        data-ui="button"
        type="button"
        class={`flex h-9 w-full items-center gap-1.5 text-[12.5px] font-medium text-mute hover:text-ink max-md:h-11 ${props.class ?? 'px-3'}`}
        onClick={() => props.onMore()}
      >
        Show more
        <span class="num font-normal text-faint">{[props.left.toLocaleString('en-US'), props.what, 'left'].filter(Boolean).join(' ')}</span>
      </button>
    </Show>
  )
}

export const drawnLines = () => drawnFirst(500, 1000)
