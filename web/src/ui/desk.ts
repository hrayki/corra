import type { CorraDesktopApi, EditMenu } from '../lib/bridge'
import { copyPicture, copyText } from '../lib/clipboard'
import { hubOrigin } from '../lib/auth'
import { bind, pressed } from '../lib/keymap'
import { route } from '../lib/nav'
import { openFile } from '../lib/panel'
import { openMenuAt, type MenuItem } from './menus'
import { offeredAt, pathItems } from './rightclick'

type At = { target: EventTarget | null; clientX: number; clientY: number }
type Edits = CorraDesktopApi['windows']['edit']

const PICTURE = 'img:is([data-picture], [data-media-path], [data-copies])'

function savePicture(img: HTMLImageElement, src: string) {
  const a = document.createElement('a')
  a.href = src
  a.download = (img.dataset.mediaPath ?? img.alt).split('/').pop() || 'image'
  document.body.append(a)
  a.click()
  a.remove()
}

function pictureItems(img: HTMLImageElement): MenuItem[] {
  const src = img.dataset.picture ?? img.src
  return [
    { label: 'Copy image', onSelect: () => void copyPicture(src) },
    { label: 'Save image', onSelect: () => savePicture(img, src) },
  ]
}

function fileItems(link: HTMLElement): MenuItem[] {
  const { file, line } = link.dataset
  const at = route()
  return [
    { label: 'Open', onSelect: () => openFile({ path: file!, line: line ? Number(line) : undefined }) },
    ...pathItems(at.kind === 'thread' ? at.id : undefined, file!),
  ]
}

function linkItems(link: HTMLAnchorElement): MenuItem[] {
  const own = link.getAttribute('href')!.startsWith('#')
  const to = link.protocol === 'mailto:' ? link.pathname : own ? `${hubOrigin()}/${link.hash}` : link.href
  return [
    { label: 'Open', onSelect: () => link.click() },
    ...(own && !hubOrigin() ? [] : [{ label: 'Copy link', onSelect: () => void copyText(to) }]),
  ]
}

function thingItems(target: Element): MenuItem[] {
  const img = target.closest<HTMLImageElement>(PICTURE)
  if (img) return pictureItems(img)
  const file = target.closest<HTMLElement>('[data-file]')
  if (file) return fileItems(file)
  const link = target.closest<HTMLAnchorElement>('a[target="_blank"], .md a[href]')
  return link ? linkItems(link) : []
}

function codeItems(target: Element): MenuItem[] {
  const code = target.closest<HTMLElement>('pre, code')
  const text = code?.innerText ?? ''
  return code && text ? [{ label: 'Copy', onSelect: () => void copyText(text) }] : []
}

function selectionAt(target: Element): Selection | undefined {
  const sel = getSelection()
  return sel && !sel.isCollapsed && sel.toString().trim() && (target === document.body || sel.containsNode(target, true)) ? sel : undefined
}

export function itemsAt(target: Element, edit: Edits): MenuItem[] {
  const thing = thingItems(target)
  if (selectionAt(target)) {
    const copy: MenuItem = { label: 'Copy', onSelect: () => void edit({ kind: 'copy' }) }
    return thing.length ? [copy, 'sep', ...thing] : [copy]
  }
  const around = offeredAt(target)
  if (thing.length) return around.length ? [...thing, 'sep', ...around] : thing
  const inside = target.closest('code') && !target.closest('pre') ? codeItems(target) : []
  const all = [...inside, ...around]
  return all.length ? all : codeItems(target)
}

function editItems(m: EditMenu, edit: Edits): MenuItem[] {
  const item = (label: string, kind: keyof EditMenu['can']): MenuItem => ({
    label,
    disabled: !m.can[kind],
    onSelect: () => void edit({ kind }),
  })
  if (!m.editable) return m.text ? [{ label: 'Copy', onSelect: () => void copyText(m.text) }] : []
  const spelling: MenuItem[] = m.word
    ? [
        ...m.suggestions.map((word) => ({ label: word, onSelect: () => void edit({ kind: 'correct', word }) })),
        { label: 'Add to dictionary', onSelect: () => void edit({ kind: 'learn', word: m.word }) },
        'sep',
      ]
    : []
  return [
    ...spelling,
    item('Undo', 'undo'),
    item('Cut', 'cut'),
    item('Copy', 'copy'),
    item('Paste', 'paste'),
    item('Select all', 'selectAll'),
  ]
}

const usable = (items: MenuItem[]) => items.some((it) => typeof it === 'object' && 'onSelect' in it && !it.disabled)

function placed(e: MouseEvent, target: Element): At {
  if (e.button === 2) return e
  const sel = selectionAt(target)
  const box = (sel ? sel.getRangeAt(0) : target).getBoundingClientRect()
  const inside = e.clientX > box.left && e.clientX < box.right && e.clientY > box.top && e.clientY < box.bottom
  return inside ? e : { target, clientX: box.left, clientY: box.bottom }
}

function answerRightClicks(d: CorraDesktopApi) {
  let last: At | undefined
  document.addEventListener('contextmenu', (e) => {
    last = undefined
    if (e.defaultPrevented || !(e.target instanceof Element)) return
    const at = placed(e, e.target)
    const items = itemsAt(e.target, d.windows.edit)
    if (!usable(items)) {
      last = at
      return
    }
    e.preventDefault()
    openMenuAt(at, items)
  })
  d.windows.onEditMenu((m) => {
    const at = m.framed ? { target: null, clientX: m.framed.x, clientY: m.framed.y } : last
    const items = editItems(m, d.windows.edit)
    if (at && usable(items)) openMenuAt(at, items)
  })
}

const KEYS = { 'mod+w': 'close', 'mod+q': 'quit', 'mod+n': 'new', 'mod+,': 'settings', f11: 'fullscreen' } as const

function answerKeys(d: CorraDesktopApi) {
  bind('global', (e) => {
    if (document.activeElement?.closest('[data-ui="terminal-panel"]')) return false
    for (const [chord, key] of Object.entries(KEYS)) {
      if (!pressed(e, chord)) continue
      if (!e.repeat) void d.windows.press(key)
      return true
    }
    return false
  })
}

export function actLikeAnApp(d: CorraDesktopApi) {
  answerRightClicks(d)
  answerKeys(d)
}
