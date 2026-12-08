import { createSignal } from 'solid-js'
import type { Thread } from '../proto/Thread'
import { call } from './store'

try {
  localStorage.removeItem('corra:seen')
} catch {}

const looking = () => document.visibilityState === 'visible' && document.hasFocus()
const [isLooking, setLooking] = createSignal(looking())
window.addEventListener('focus', () => setLooking(looking()))
window.addEventListener('blur', () => setLooking(looking()))
document.addEventListener('visibilitychange', () => setLooking(looking()))
export { isLooking }

export function unread(t: Pick<Thread, 'status' | 'last_reply_seq' | 'seen_seq'>) {
  return t.status === 'idle' && t.last_reply_seq > t.seen_seq
}

export function markSeen(t: Thread) {
  if (t.seen_seq >= t.last_reply_seq) return
  void call({ op: 'mark_seen', thread: t.id, seq: t.last_reply_seq }).catch(() => {})
}

export function markUnread(t: Thread) {
  return call({ op: 'mark_unread', thread: t.id })
}
