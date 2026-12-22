import { happened, type Happening } from './scene'

const SETTLES_MS = 800

const opened = new Map<string, number>()
const seen = new Set<string>()

export function opens(thread: string): () => void {
  opened.set(thread, performance.now())
  return () => opened.delete(thread)
}

function arrived(thread: string | undefined, item: string): boolean {
  const at = thread && opened.get(thread)
  if (!at || performance.now() - at < SETTLES_MS || seen.has(item)) return false
  seen.add(item)
  return true
}

export function arrives(el: HTMLElement, thread: string | undefined, item: string, name: Happening): void {
  if (!arrived(thread, item)) return
  el.dataset.new = ''
  happened(name, el)
}
