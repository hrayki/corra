import { For, Show, createEffect, on } from 'solid-js'
import { ago } from '../lib/format'
import type { Message } from '../lib/said'
import type { Peek } from './peek'

type Props = {
  said: Message[]
  now: string | undefined
  going: string | undefined
  onPick: (m: Message) => void
}

const fade = '[mask-image:linear-gradient(to_bottom,transparent,black_12px,black_calc(100%-12px),transparent)]'

function follow(list: () => HTMLElement | undefined, props: Props) {
  createEffect(
    on([() => props.now, () => props.said.length], () =>
      queueMicrotask(() => {
        const el = list()
        const row = el?.querySelector<HTMLElement>('[aria-current="true"]')
        if (el && row) el.scrollTop = row.offsetTop - (el.clientHeight - row.offsetHeight) / 2
      }),
    ),
  )
}

export function MessageList(props: Props) {
  let list: HTMLElement | undefined
  follow(() => list, props)
  return (
    <div data-ui="message-list" class="-ml-1 flex min-h-0 flex-col rounded-xl pl-2.5">
      <nav ref={list} aria-label="Your messages" class={`no-scrollbar relative min-h-0 overflow-y-auto py-3 pr-4 ${fade}`}>
        <For each={props.said}>
          {(s) => (
            <button
              data-ui="button"
              type="button"
              aria-current={s.item === props.now ? 'true' : undefined}
              title={s.text}
              class="group/said flex h-7 w-full min-w-0 items-center gap-2.5 text-left text-[12.5px]"
              classList={{
                'font-medium text-ink': s.item === props.now,
                'text-mute hover:text-ink': s.item !== props.now,
                pulse: s.item === props.going,
              }}
              onClick={() => props.onPick(s)}
            >
              <Tick now={s.item === props.now} />
              <span class="min-w-0 truncate">{s.text}</span>
            </button>
          )}
        </For>
      </nav>
    </div>
  )
}

function Tick(props: { now: boolean }) {
  return (
    <span class="flex w-5 shrink-0">
      <span class={`h-[2px] rounded-full ${props.now ? 'w-5 bg-ink' : 'w-3 bg-ink/25 group-hover/said:bg-ink/50'}`} />
    </span>
  )
}

export function MessageTicks(props: Props & { peek: Peek }) {
  let list: HTMLElement | undefined
  follow(() => list, props)
  return (
    <div
      ref={(el) => props.peek.root(el)}
      data-ui="message-list"
      class="relative -ml-1 flex min-h-0 w-fit flex-col rounded-xl pl-2.5"
      {...props.peek.pointer}
    >
      <button
        data-ui="button"
        type="button"
        aria-label="Your messages"
        aria-expanded={props.peek.open()}
        class="flex min-h-0 flex-col rounded-lg pr-2.5"
        onClick={() => props.peek.toggle()}
      >
        <span ref={list} class={`relative min-h-0 overflow-y-hidden py-3 ${fade}`}>
          <For each={props.said}>
            {(s) => (
              <span class="flex h-[13px] items-center" aria-current={s.item === props.now ? 'true' : undefined}>
                <Tick now={s.item === props.now} />
              </span>
            )}
          </For>
        </span>
      </button>
      <Show when={props.peek.open()}>
        <Peeked {...props} />
      </Show>
    </div>
  )
}

function Peeked(props: Props) {
  let list: HTMLDivElement | undefined
  follow(() => list, props)
  return (
    <section
      aria-label="Your messages"
      class="absolute top-0 -left-2 z-10 flex max-h-[min(26rem,calc(100cqh-1.5rem))] w-80 flex-col rounded-xl border border-line bg-raised shadow-[var(--shadow)]"
    >
      <h2 class="shrink-0 px-4 pt-3 pb-1 text-[12px] font-medium text-faint">Your messages</h2>
      <div ref={list} class="relative min-h-0 overflow-y-auto px-1.5 pb-1.5 text-[13px]">
        <For each={props.said}>
          {(s) => (
            <button
              data-ui="button"
              type="button"
              aria-current={s.item === props.now ? 'true' : undefined}
              title={s.text}
              class="flex h-8 w-full min-w-0 items-center gap-3 rounded-lg px-2.5 text-left hover:bg-ink/[0.04]"
              classList={{ 'bg-ink/[0.06] font-medium': s.item === props.now, pulse: s.item === props.going }}
              onClick={() => props.onPick(s)}
            >
              <span class="min-w-0 flex-1 truncate">{s.text}</span>
              <Show when={s.at}>{(at) => <span class="num shrink-0 text-[12px] font-normal text-faint">{ago(at())}</span>}</Show>
            </button>
          )}
        </For>
      </div>
    </section>
  )
}
