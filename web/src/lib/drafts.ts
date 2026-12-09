import { prefs, type DraftImage } from './prefs'

const images = new Map<string, DraftImage[]>(prefs.draftImages.get())
prefs.draftImages.clear()

export function persistDrafts() {
  if (images.size) prefs.draftImages.set([...images])
}

export function loadDraft(key: string): { text: string; images: DraftImage[] } {
  return { text: prefs.draft(key).get(), images: images.get(key) ?? [] }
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
