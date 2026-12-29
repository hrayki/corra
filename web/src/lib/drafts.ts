import { createSignal } from 'solid-js'
import { newUuidV7 } from './conn'
import { prefs, type SavedImage, type Sending } from './prefs'

export type DraftImage = { file: File; media_type: string; url: string }

type Kept = { file: File; media_type: string }

const PICTURES = 'pictures'

function fromSession(saved: SavedImage): Kept {
  const bytes = Uint8Array.from(atob(saved.data), (c) => c.charCodeAt(0))
  return { file: new File([bytes], saved.name ?? 'image', { type: saved.media_type }), media_type: saved.media_type }
}

let opening: Promise<IDBDatabase> | undefined

function open(): Promise<IDBDatabase> {
  opening ??= new Promise((resolve, reject) => {
    const req = indexedDB.open('corra-drafts', 1)
    req.onupgradeneeded = () => {
      const store = req.result.createObjectStore(PICTURES)
      for (const [key, list] of prefs.draftImages.get()) store.put(list.map(fromSession), key)
      prefs.draftImages.clear()
    }
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('no draft store'))
  })
  return opening
}

async function inStore<T>(mode: IDBTransactionMode, ask: (pictures: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const tx = (await open()).transaction(PICTURES, mode)
  const req = ask(tx.objectStore(PICTURES))
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve(req.result)
    tx.onerror = tx.onabort = () => reject(tx.error ?? new Error('the draft store refused'))
  })
}

const [atRisk, setAtRisk] = createSignal<ReadonlySet<string>>(new Set())
export const losesAttachments = () => atRisk().size > 0

function risk(what: string, on: boolean) {
  if (atRisk().has(what) === on) return
  const next = new Set(atRisk())
  if (on) next.add(what)
  else next.delete(what)
  setAtRisk(next)
}

export const holdDraftFiles = (key: string, count: number) => risk(`files ${key}`, count > 0)

let saving: Promise<void> = Promise.resolve()

export const draftsSaved = () => saving

export function loadDraftImages(key: string): Promise<DraftImage[]> {
  return inStore<Kept[] | undefined>('readonly', (pictures) => pictures.get(key))
    .then((kept) => (kept ?? []).map((k) => ({ ...k, url: URL.createObjectURL(k.file) })))
    .catch((e) => {
      console.warn("couldn't read a draft's pictures", e)
      return []
    })
}

const write = (key: string, kept: Kept[]): Promise<unknown> =>
  kept.length ? inStore('readwrite', (pictures) => pictures.put(kept, key)) : inStore('readwrite', (pictures) => pictures.delete(key))

export function saveDraftImages(key: string, list: DraftImage[]) {
  const kept: Kept[] = list.map(({ file, media_type }) => ({ file, media_type }))
  saving = saving
    .then(() => write(key, kept))
    .then(() => risk(`pictures ${key}`, false))
    .catch((e) => {
      console.warn("couldn't keep a draft's pictures", e)
      risk(`pictures ${key}`, kept.length > 0)
    })
}

export const loadDraft = (key: string) => prefs.draft(key).get()

const page = newUuidV7()
const lockOf = (owner: string) => `corra-sending-${owner}`
const locks = typeof navigator === 'undefined' ? undefined : navigator.locks
void locks?.request(lockOf(page), () => new Promise(() => {}))

export type CutOff = { text: string; images: DraftImage[] }

export async function takeCutOff(key: string, giveBack: (cut: CutOff[]) => void): Promise<void> {
  if (!prefs.sending(key).get().length) return
  const held = new Set((await locks?.query())?.held?.map((l) => l.name))
  const cutOff = prefs
    .sending(key)
    .get()
    .filter((s) => s.owner !== page && !held.has(lockOf(s.owner)))
  const images = new Map(await Promise.all(cutOff.map(async (s) => [s.id, await loadDraftImages(s.id)] as const)))
  const all = prefs.sending(key).get()
  const mine = all.filter((s) => images.has(s.id))
  if (!mine.length) return
  giveBack(mine.map((s) => ({ text: s.text, images: images.get(s.id)! })))
  keepSending(
    key,
    all.filter((s) => !images.has(s.id)),
  )
  for (const [id, had] of images) if (had.length) saveDraftImages(id, [])
}

function keepSending(key: string, list: Sending[]) {
  if (list.length) prefs.sending(key).set(list)
  else prefs.sending(key).clear()
}

const [sending, setSending] = createSignal(0)
export const isSending = () => sending() > 0

export function holdSending(key: string, text: string, images: DraftImage[]): () => void {
  const id = newUuidV7()
  if (text.trim() || images.length) keepSending(key, [...prefs.sending(key).get(), { id, owner: page, text }])
  if (images.length) saveDraftImages(id, images)
  setSending((n) => n + 1)
  return () => {
    setSending((n) => n - 1)
    if (images.length) saveDraftImages(id, [])
    keepSending(
      key,
      prefs
        .sending(key)
        .get()
        .filter((s) => s.id !== id),
    )
  }
}

export function saveDraftText(key: string, text: string) {
  if (text) prefs.draft(key).set(text)
  else prefs.draft(key).clear()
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
