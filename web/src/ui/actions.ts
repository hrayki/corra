import { call } from '../lib/transport'
import type { Thread } from '../proto/Thread'
import { markUnread, unread } from '../lib/seen'
import { ranByThisAgent, state, threadCaps } from '../lib/state'
import { nowhereToRun } from '../lib/machines'
import { startedBy } from '../lib/nested'
import { holdsTurn } from '../lib/status'
import type { MenuItem } from './menus'
import { openRename, setMoving, setSettling } from '../lib/dialogs'
import { go, goUp, route } from '../lib/nav'
import { errorText } from '../lib/action'
import type { CallOf } from '../lib/reply'

type Act = Exclude<MenuItem, string | { heading: string }>

const childrenAtWork = (t: Thread) =>
  startedBy(Object.values(state.threads), t.id).filter((k) => k.nested && !k.settled_at && holdsTurn(k.status)).length

export type ThreadActs = { pin: Act; settle: Act; rename: Act; unread: Act; fork?: Act; move?: Act; trash: Act }

export const canMove = (t: Thread) =>
  (!t.nested || !state.projects[t.project]) && Object.keys(state.projects).some((id) => id !== t.project)

export function threadActs(t: Thread, onError: (message: string) => void): ThreadActs {
  const run = (p: Promise<unknown>) => void p.catch((e) => onError(errorText(e)))
  const set = (body: Omit<CallOf<'update_thread'>, 'op' | 'thread'>) => run(call({ op: 'update_thread', thread: t.id, ...body }))
  return {
    pin: { label: t.pinned_at ? 'Unpin' : 'Pin', onSelect: () => set({ pinned: !t.pinned_at }) },
    settle: {
      label: t.settled_at ? 'Reopen' : 'Settle',
      hint: !t.settled_at ? 'done for now' : nowhereToRun(t) ? 'move it first' : '',
      disabled: !!t.settled_at && !!nowhereToRun(t),
      onSelect: () => {
        const working = t.settled_at ? 0 : childrenAtWork(t)
        if (working) setSettling({ thread: t, working })
        else set({ settled: !t.settled_at })
      },
    },
    rename: { label: 'Rename', onSelect: () => openRename(t) },
    unread: {
      label: 'Mark as unread',
      disabled: t.status !== 'idle' || !t.last_reply_seq || unread(t),
      onSelect: () => run(markUnread(t)),
    },
    fork: threadCaps(t.id).supports_fork
      ? {
          label: 'Fork',
          hint: t.session_id ? '' : 'after the first reply',
          disabled:
            !t.session_id || !!nowhereToRun(t) || (!!state.live[t.id] && !ranByThisAgent(t.id, state.views[t.id]?.turns.at(-1)?.seq)),
          onSelect: () => run(call({ op: 'fork_thread', thread: t.id }).then((n) => go({ kind: 'thread', id: n.id }))),
        }
      : undefined,
    move: canMove(t)
      ? {
          label: 'Move to project…',
          hint: holdsTurn(t.status) ? "once it's done" : '',
          disabled: holdsTurn(t.status),
          onSelect: () => setMoving(t),
        }
      : undefined,
    trash: {
      label: 'Move to trash',
      danger: true,
      onSelect: () =>
        run(
          call({ op: 'update_thread', thread: t.id, hidden: true }).then(() => {
            const r = route()
            if (r.kind === 'thread' && r.id === t.id) goUp({ kind: 'home' })
          }),
        ),
    },
  }
}

export function threadActions(t: Thread, onError: (message: string) => void): MenuItem[] {
  const { pin, settle, rename, unread, fork, move, trash } = threadActs(t, onError)
  return [pin, settle, rename, unread, ...(fork ? [fork] : []), ...(move ? [move] : []), 'sep', trash]
}
