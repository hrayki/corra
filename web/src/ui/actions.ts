import { call } from '../lib/transport'
import { state } from '../lib/state'
import type { Thread } from '../proto/Thread'
import { markUnread, unread } from '../lib/seen'
import type { MenuItem } from './menus'
import { paired, providerLabel, providerOf } from '../lib/catalog'
import { openRename } from '../lib/dialogs'
import { holdsTurn } from '../lib/status'
import { go, route } from '../lib/nav'
import { errorText } from '../lib/action'
import type { CallOf } from '../lib/reply'

export function threadActions(t: Thread, onError: (message: string) => void): MenuItem[] {
  const run = (p: Promise<unknown>) => void p.catch((e) => onError(errorText(e)))
  const set = (body: Omit<CallOf<'update_thread'>, 'op' | 'thread'>) => run(call({ op: 'update_thread', thread: t.id, ...body }))
  const items: MenuItem[] = [
    { label: t.pinned_at ? 'Unpin' : 'Pin', onSelect: () => set({ pinned: !t.pinned_at }) },
    {
      label: t.settled_at ? 'Reopen' : 'Settle',
      hint: t.settled_at ? '' : 'done for now',
      onSelect: () => set({ settled: !t.settled_at }),
    },
    {
      label: 'Rename',
      onSelect: () => openRename(t),
    },
    {
      label: 'Mark as unread',
      disabled: t.status !== 'idle' || !t.last_reply_seq || unread(t),
      onSelect: () => run(markUnread(t)),
    },
    {
      label: 'Fork',
      onSelect: () => run(call({ op: 'fork_thread', thread: t.id }).then((n) => go({ kind: 'thread', id: n.id }))),
    },
  ]
  if (state.conn === 'open') {
    const project = state.projects[t.project]
    const machine = t.machine ? state.machines[t.machine] : undefined
    const targets: MenuItem[] = []
    const idle = !holdsTurn(t.status)
    const move = (to?: string) => run(call({ op: 'move_thread', thread: t.id, machine: to }))
    if (project && providerOf(project.provider)?.creates_machines && machine && paired(machine.provider)) {
      targets.push({
        label: `A new ${providerLabel(project.provider)} machine`,
        disabled: !idle,
        onSelect: () => move(undefined),
      })
    }
    for (const m of Object.values(state.machines)) {
      if (m.status !== 'connected' || m.id === t.machine || !paired(m.provider)) continue
      targets.push({ label: m.name, disabled: !idle, onSelect: () => move(m.id) })
    }
    if (targets.length) items.push('sep', { heading: idle ? 'Move to' : 'Move to (when the agent is idle)' }, ...targets)
  }
  items.push('sep', {
    label: 'Move to trash',
    danger: true,
    onSelect: () =>
      run(
        call({ op: 'update_thread', thread: t.id, hidden: true }).then(() => {
          const r = route()
          if (r.kind === 'thread' && r.id === t.id) go({ kind: 'home' })
        }),
      ),
  })
  return items
}
