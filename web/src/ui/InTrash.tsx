import { Show } from 'solid-js'
import TrashIcon from '~glyph/trash'
import type { Thread } from '../proto/Thread'
import { useAction } from '../lib/action'
import { changeThread } from '../lib/changeThread'
import { stopThread } from '../lib/feed'
import { goneAfter } from '../lib/format'
import { state } from '../lib/state'
import { holdsTurn } from '../lib/status'
import { Btn } from './controls'

export function InTrash(props: { thread: Thread; onError: (message: string) => void }) {
  const { run, busy } = useAction((e) => props.onError(e))
  const until = () => {
    const days = state.settings?.retention_days
    return days && !props.thread.pinned_at ? goneAfter(props.thread.hidden_at! + days * 86_400_000) : ''
  }
  return (
    <div role="status" class="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-b border-line bg-panel px-4 py-1.5 text-[13px]">
      <TrashIcon size={15} class="shrink-0 text-mute" />
      <span class="min-w-0 flex-1 basis-52 py-1">
        <span class="font-medium">This thread is in the trash.</span> <span class="text-mute">{until()}</span>
      </span>
      <span class="ml-auto flex gap-2">
        <Show when={holdsTurn(props.thread.status)}>
          <Btn small kind="ghost" class="max-md:h-10" disabled={busy()} onClick={() => void run(() => stopThread(props.thread.id))}>
            Stop the agent
          </Btn>
        </Show>
        <Btn small class="max-md:h-10" disabled={busy()} onClick={() => void run(() => changeThread(props.thread.id, { hidden: false }))}>
          Restore
        </Btn>
      </span>
    </div>
  )
}
