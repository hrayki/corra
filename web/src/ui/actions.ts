import type { Thread } from '../proto/Thread'
import { markUnread, unread } from '../lib/seen'
import { ranByThisAgent, state, threadCaps } from '../lib/state'
import { nowhereToRun } from '../lib/machines'
import { isManager, projectList } from '../lib/managers'
import { startedBy } from '../lib/nested'
import { holdsTurn } from '../lib/status'
import type { MenuItem } from './menus'
import { openMove, openRename, openSettle } from '../lib/dialogs'
import { from, spot } from '../lib/spot'
import { go, goUp, route } from '../lib/nav'
import { errorText } from '../lib/action'
import { pushToast, toastHere } from '../lib/toast'
import { changeThread, forkThread } from '../lib/changeThread'

type Act = Exclude<MenuItem, string | { heading: string }>

const childrenAtWork = (t: Thread) =>
  startedBy(Object.values(state.threads), t.id).filter((k) => k.nested && !k.settled_at && holdsTurn(k.status)).length

export type ThreadActs = {
  pin?: Act
  settle?: Act
  rename: Act
  unread?: Act
  fork?: Act
  move?: Act
  trash: Act
  manage?: Act
  settings?: Act
}

export const canMove = (t: Thread) =>
  !isManager(t) && (!t.nested || !state.projects[t.project]) && projectList().some((p) => p.id !== t.project)

export function threadActs(t: Thread, onError: (message: string) => void): ThreadActs {
  const run = (p: Promise<unknown>) => {
    const at = spot()
    p.catch((e) => from(at, () => onError(errorText(e))))
  }
  const rename: Act = { label: 'Rename', onSelect: () => openRename(t) }
  if (t.hidden_at) {
    const restore = () => run(changeThread(t.id, { hidden: false }))
    return { rename, trash: { label: 'Restore', onSelect: restore } }
  }
  const manager = isManager(t)
  return {
    manage:
      manager || t.nested
        ? undefined
        : {
            label: 'Make it a manager…',
            hint: holdsTurn(t.status) ? "once it's done" : '',
            disabled: holdsTurn(t.status),
            onSelect: () => go({ kind: 'new-manager', from: t.id }),
          },
    settings: manager ? { label: 'Settings', onSelect: () => go({ kind: 'manager', id: t.id }) } : undefined,
    pin: manager ? undefined : { label: t.pinned_at ? 'Unpin' : 'Pin', onSelect: () => run(changeThread(t.id, { pinned: !t.pinned_at })) },
    settle: manager
      ? undefined
      : {
          label: t.settled_at ? 'Reopen' : 'Settle',
          hint: !t.settled_at ? 'done for now' : nowhereToRun(t) ? 'move it first' : '',
          disabled: !!t.settled_at && !!nowhereToRun(t),
          onSelect: () => {
            const working = t.settled_at ? 0 : childrenAtWork(t)
            if (working) openSettle(t, working)
            else run(changeThread(t.id, { settled: !t.settled_at }))
          },
        },
    rename,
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
          onSelect: () => run(forkThread(t.id)),
        }
      : undefined,
    move: canMove(t)
      ? {
          label: 'Move to project…',
          hint: holdsTurn(t.status) ? "once it's done" : '',
          disabled: holdsTurn(t.status),
          onSelect: () => openMove(t),
        }
      : undefined,
    trash: {
      label: 'Move to trash',
      danger: true,
      onSelect: () => {
        const { id } = t
        const r = route()
        const open = r.kind === 'thread' && r.id === id
        const tell = toastHere()
        const failed = (e: unknown) => tell(errorText(e))
        changeThread(id, { hidden: true }).catch(failed)
        if (open) goUp({ kind: 'home' })
        pushToast(
          'Moved to trash',
          'info',
          () => {
            changeThread(id, { hidden: false }).catch(failed)
            if (open) go({ kind: 'thread', id })
          },
          id,
        )
      },
    },
  }
}

export function threadActions(t: Thread, onError: (message: string) => void): MenuItem[] {
  const { pin, settle, rename, unread, fork, move, manage, settings, trash } = threadActs(t, onError)
  return [...[pin, settle, rename, unread, fork, move, manage, settings].filter((a) => !!a), 'sep', trash]
}
