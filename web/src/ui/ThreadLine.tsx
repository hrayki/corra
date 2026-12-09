import { Show } from 'solid-js'
import { liveStatus, state } from '../lib/store'
import { shownStatus, statusTone, statusWord } from '../lib/status'
import { unread } from '../lib/seen'
import { ago } from '../lib/format'
import { personalMachineOf, threadFolderLabel } from '../lib/machines'
import type { Thread } from '../proto/Thread'
import { AgentIcon } from './icons'
import { StatusMark } from './status'
import { href } from '../lib/route'

export function ThreadLine(props: { t: Thread; project?: boolean }) {
  const shown = () => shownStatus(liveStatus(props.t), unread(props.t), false)
  const word = () => statusWord(shown(), { settled: !!props.t.settled_at })
  const label = () => {
    const pm = personalMachineOf(props.t)
    const proj = state.projects[props.t.project]?.name ?? 'Other'
    if (!pm) return proj
    const folder = threadFolderLabel(props.t, proj)
    return folder && folder !== pm.name ? `${pm.name} · ${folder}` : pm.name
  }
  return (
    <a
      href={href({ kind: 'thread', id: props.t.id })}
      class="flex min-w-0 items-center gap-3 border-t border-line/60 px-3.5 py-2.5 first:border-t-0 hover:bg-ink/[0.03] max-md:py-3"
    >
      <Show when={props.project} fallback={<AgentIcon agent={props.t.agent} size={14} />}>
        <StatusMark status={shown()} />
      </Show>
      <span class="min-w-0 flex-1">
        <span class="block truncate text-[14px]">{props.t.title}</span>
        <Show when={props.project}>
          <span class="block truncate text-[12.5px] text-mute">
            {label()} · <span class={statusTone[shown()]}>{word()}</span>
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
