import { Show, type JSX } from 'solid-js'
import type { Shown, Tone } from '../lib/status'

export function StatusMark(props: { status: Shown; class?: string }) {
  return (
    <span class={`relative inline-flex size-3.5 shrink-0 items-center justify-center ${props.class ?? ''}`} aria-hidden="true">
      <Show when={props.status === 'running' || props.status === 'starting'}>
        <span class="size-2 rounded-full bg-accent pulse" />
      </Show>
      <Show when={props.status === 'waiting' || props.status === 'asks'}>
        <span class="size-2 rounded-full bg-warn" />
      </Show>
      <Show when={props.status === 'error'}>
        <span class="size-2 rounded-full bg-bad" />
      </Show>
      <Show when={props.status === 'done'}>
        <span class="size-2 rounded-full bg-done" />
      </Show>
      <Show when={props.status === 'background'}>
        <span class="size-2 rounded-full border-[1.5px] border-mute" />
      </Show>
      <Show when={props.status === 'idle'}>
        <span class="size-1.5 rounded-full bg-faint/60" />
      </Show>
    </span>
  )
}

export function Dot(props: { tone: Tone; text: JSX.Element }) {
  return (
    <span class="inline-flex max-w-full min-w-0 items-start gap-1.5 text-[12.5px] font-normal text-mute">
      <span
        class="mt-[6.5px] size-1.5 shrink-0 rounded-full"
        classList={{
          'bg-ok': props.tone === 'ok',
          'bg-warn': props.tone === 'warn',
          'bg-bad': props.tone === 'bad',
          'bg-accent': props.tone === 'accent',
          'border border-faint': props.tone === 'off',
        }}
      />
      <span class="min-w-0 overflow-hidden text-ellipsis" classList={{ 'text-bad': props.tone === 'bad' }}>
        {props.text}
      </span>
    </span>
  )
}
