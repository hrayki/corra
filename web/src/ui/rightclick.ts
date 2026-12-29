import { copyText } from '../lib/clipboard'
import { onThisComputer, showFile } from '../lib/download'
import { joinPath } from '../lib/filelinks'
import { state } from '../lib/state'
import type { MenuItem } from './menus'

const offered = new WeakMap<Element, () => MenuItem[]>()

export const offers = (el: Element, items: () => MenuItem[]) => void offered.set(el, items)

export const copies = (el: Element, label: string, text: () => string) =>
  offers(el, () => (text() ? [{ label, onSelect: () => void copyText(text()) }] : []))

export function pathItems(thread: string | undefined, path: string): MenuItem[] {
  const whole = joinPath(state.threads[thread ?? '']?.cwd ?? '', path)
  return [
    { label: 'Copy path', onSelect: () => void copyText(whole) },
    ...(thread && onThisComputer(thread) ? [{ label: 'Show in folder', onSelect: () => void showFile(thread, whole) }] : []),
  ]
}

export const isFile = (el: Element, thread: () => string | undefined, path: () => string) =>
  offers(el, () => (path() ? pathItems(thread(), path()) : []))

export function offeredAt(target: Element): MenuItem[] {
  const items: MenuItem[] = []
  for (let el: Element | null = target; el; el = el.parentElement) items.push(...(offered.get(el)?.() ?? []))
  return items
}
