import { createSignal } from 'solid-js'
import { prefs, type SavedImage } from './prefs'

export type DraftImage = { file: File; media_type: string; url: string }

function fromSaved(saved: SavedImage): DraftImage {
  const bytes = Uint8Array.from(atob(saved.data), (c) => c.charCodeAt(0))
  const file = new File([bytes], saved.name ?? 'image', { type: saved.media_type })
  return { file, media_type: saved.media_type, url: URL.createObjectURL(file) }
}

async function toSaved(image: DraftImage): Promise<SavedImage> {
  const bytes = new Uint8Array(await image.file.arrayBuffer())
  let text = ''
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return { name: image.file.name, media_type: image.media_type, data: btoa(text) }
}

const images = new Map<string, DraftImage[]>(prefs.draftImages.get().map(([key, list]) => [key, list.map(fromSaved)]))
prefs.draftImages.clear()

export async function persistDrafts() {
  if (!images.size) return
  const saved = await Promise.all(
    [...images].map(async ([key, list]): Promise<[string, SavedImage[]]> => [key, await Promise.all(list.map(toSaved))]),
  )
  prefs.draftImages.set(saved)
}

export function loadDraft(key: string): { text: string; images: DraftImage[] } {
  const cut = prefs.sending(key)
  const unsent = cut.get()
  if (unsent.length) {
    saveDraftText(key, [...unsent, prefs.draft(key).get()].filter(Boolean).join('\n\n'))
    cut.clear()
  }
  return { text: prefs.draft(key).get(), images: images.get(key) ?? [] }
}

const [sending, setSending] = createSignal(0)
export const isSending = () => sending() > 0

export function holdSending(key: string, text: string): () => void {
  const held = prefs.sending(key)
  if (text.trim()) held.set([...held.get(), text])
  setSending((n) => n + 1)
  return () => {
    setSending((n) => n - 1)
    const left = held.get()
    const at = left.indexOf(text)
    if (at < 0) return
    left.splice(at, 1)
    if (left.length) held.set(left)
    else held.clear()
  }
}

export function saveDraftText(key: string, text: string) {
  if (text) prefs.draft(key).set(text)
  else prefs.draft(key).clear()
}

export function saveDraftImages(key: string, list: DraftImage[]) {
  if (list.length) images.set(key, list)
  else images.delete(key)
}

const ITEM = /^(\s*)(?:(\d+)([.)])|([-*+]))(\s+)(.*)$/

export function continueList(value: string, start: number, end: number): { value: string; caret: number } | null {
  if (start !== end) return null
  const lineStart = value.lastIndexOf('\n', start - 1) + 1
  const nl = value.indexOf('\n', start)
  const lineEnd = nl < 0 ? value.length : nl
  const m = ITEM.exec(value.slice(lineStart, lineEnd))
  if (!m) return null
  const [, indent, num, punct, bullet, gap, content] = m
  const markerEnd = lineStart + indent.length + (num ? num.length + 1 : 1) + gap.length
  if (start < markerEnd) return null
  if (!content.trim()) {
    return { value: value.slice(0, lineStart) + value.slice(lineEnd), caret: lineStart }
  }
  const next = `\n${indent}${num ? `${Number(num) + 1}${punct}` : bullet} `
  return { value: value.slice(0, start) + next + value.slice(start), caret: start + next.length }
}
