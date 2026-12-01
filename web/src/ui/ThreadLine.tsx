import { Show } from 'solid-js'
import { liveStatus, state } from '../lib/store'
import { shownStatus } from '../lib/status'
import { unread } from '../lib/seen'
import { ago } from '../lib/format'
import type { Thread } from '../proto/Thread'
import { AgentIcon, StatusMark, statusTone, statusWord } from './bits'

export function ThreadLine(props: { t: Thread; project?: boolean }) {
  const shown = () => shownStatus(liveStatus(props.t), unread(props.t), false)
  const word = () => (props.t.settled_at && shown() === 'idle' ? 'Settled' : statusWord[shown()])
  return (
    <a
      href={`#/t/${props.t.id}`}
      class="flex min-w-0 items-center gap-3 border-t border-line/60 px-3.5 py-2.5 first:border-t-0 hover:bg-ink/[0.03] max-md:py-3"
    >
      <Show when={props.project} fallback={<AgentIcon agent={props.t.agent} size={14} />}>
        <StatusMark status={shown()} />
      </Show>
      <span class="min-w-0 flex-1">
        <span class="block truncate text-[14px]">{props.t.title}</span>
        <Show when={props.project}>
          <span class="block truncate text-[12.5px] text-mute">
            {state.projects[props.t.project]?.name ?? 'Other'} · <span class={statusTone[shown()]}>{word()}</span>
          </span>
        </Show>
      </span>
      <Show when={!props.project && word()}>
        <span class={`shrink-0 text-[12.5px] font-medium ${props.t.settled_at && shown() === 'idle' ? 'text-faint' : statusTone[shown()]}`}>
          {word()}
        </span>
      </Show>
      <span class="num shrink-0 text-[12px] text-faint">{ago(props.t.updated_at)}</span>
    </a>
  )
}
