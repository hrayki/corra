import { Show } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { panel } from '../lib/panel'
import { href } from '../lib/route'
import { liveStatus } from '../lib/state'
import type { ThreadFacts } from '../lib/threadFacts'
import { Changed, PanelToggle, PopOut } from './PanelToggle'
import { createPeek } from './peek'
import { StatusMark } from './status'
import { ThreadCard } from './ThreadCard'

const island = 'pointer-events-auto rounded-xl border border-line bg-raised shadow-[0_1px_3px_rgb(0_0_0/0.05)]'

export function ThreadIslands(props: { facts: ThreadFacts; away: boolean; onFind: () => void; onError: (message: string) => void }) {
  const thread = () => props.facts.thread()!
  const card = createPeek()
  return (
    <div
      ref={(el) => card.root(el)}
      class="pointer-events-none absolute inset-0 z-20 transition-[translate,opacity] duration-200 focus-within:translate-y-0 focus-within:opacity-100"
      classList={{ '-translate-y-14 opacity-0 *:pointer-events-none': props.away && !card.open() }}
    >
      <div class="flex items-start gap-2 px-3 pt-2.5" classList={{ 'pointer-events-none': props.away && !card.open() }}>
        <a
          href={href({ kind: 'home' })}
          data-ui="thread-card"
          aria-label="Back to threads"
          class={`${island} flex size-10 shrink-0 items-center justify-center md:hidden`}
        >
          <ArrowLeft size={18} />
        </a>
        <h1 class="sr-only">{thread().title}</h1>
        <div class="flex min-w-0" {...card.pointer}>
          <button
            data-ui="thread-card"
            type="button"
            aria-label="Thread details"
            aria-expanded={card.open()}
            class={`${island} flex h-8 min-w-0 items-center gap-2 pr-2 pl-2.5 text-[13px] font-medium max-md:h-10`}
            classList={{ 'border-faint!': card.open() }}
            onClick={() => card.toggle()}
          >
            <StatusMark status={liveStatus(thread())} class="-mx-[2px]" />
            <span class="min-w-0 truncate">{thread().title}</span>
            <ChevronDown size={13} class="shrink-0 text-faint" />
          </button>
        </div>
        <Show when={!panel()}>
          <div data-ui="thread-card" class={`${island} -mt-px -mr-px ml-auto flex shrink-0 md:-mt-[1.5px]`}>
            <PopOut thread={thread().id} />
            <PanelToggle>
              <Changed facts={props.facts} />
            </PanelToggle>
          </div>
        </Show>
      </div>
      <Show when={card.open()}>
        <div class="pointer-events-auto absolute top-[50px] bottom-3 left-3 w-80 max-md:top-[58px] max-md:right-3 max-md:w-auto">
          <div class="contents" {...card.pointer}>
            <ThreadCard
              facts={props.facts}
              onFind={props.onFind}
              onError={props.onError}
              onPopover={card.hold}
              class="max-h-full overflow-y-auto shadow-[var(--shadow)]"
            />
          </div>
        </div>
      </Show>
    </div>
  )
}
