import { UploadCancelled, type Outgoing, type Uploaded } from './uploaded.ts'

export const blobSrc = (sha256: string, mediaType: string) => `/blob/${sha256}?type=${encodeURIComponent(mediaType)}`
export type UploadState = { images: number; files: number; sizes: number[]; sent: number[] }

export function startUpload(items: Outgoing[]): UploadState {
  return {
    images: items.filter((i) => i.media_type).length,
    files: items.filter((i) => !i.media_type).length,
    sizes: items.map((i) => i.blob.size),
    sent: items.map(() => 0),
  }
}

const sum = (xs: number[]) => xs.reduce((a, b) => a + b, 0)

export function percent(s: UploadState): number {
  const total = sum(s.sizes)
  return total ? Math.floor((sum(s.sent.map((n, i) => Math.min(n, s.sizes[i]!))) / total) * 100) : 0
}

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`

export function uploadLabel(s: UploadState): string {
  const parts = [...(s.images ? [count(s.images, 'image', 'images')] : []), ...(s.files ? [count(s.files, 'file', 'files')] : [])]
  return `Uploading ${parts.join(' and ')} · ${percent(s)}%`
}

const BY_EXT: Record<string, string> = {
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  png: 'image/png',
  gif: 'image/gif',
  webp: 'image/webp',
  heic: 'image/heic',
  heif: 'image/heif',
  avif: 'image/avif',
  tif: 'image/tiff',
  tiff: 'image/tiff',
  bmp: 'image/bmp',
}

export function imageType(f: { name: string; type: string }): string | null {
  const byName = BY_EXT[f.name.split('.').pop()?.toLowerCase() ?? '']
  if (f.type.startsWith('image/') && f.type !== 'image/svg+xml') return f.type
  return f.type ? null : (byName ?? null)
}

type Flight = { sent: number; began: number; landed: boolean; done: Promise<Uploaded>; stop: AbortController; moved: Set<() => void> }

const AT_ONCE = 3
const KEPT = 10 * 60_000
const flights = new WeakMap<Blob, Map<string, Flight>>()
const waiting: (() => void)[] = []
let running = 0

async function inTurn<T>(run: () => Promise<T>): Promise<T> {
  if (running >= AT_ONCE) await new Promise<void>((go) => waiting.push(go))
  running++
  try {
    return await run()
  } finally {
    running--
    waiting.shift()?.()
  }
}

export type Target = { to: string; machine?: string }

export function sendFile(target: Target, item: Outgoing, token: string | undefined): Flight {
  const key = `${target.machine ?? ''} ${target.to}`
  const mine = flights.get(item.blob) ?? new Map<string, Flight>()
  flights.set(item.blob, mine)
  const old = mine.get(key)
  if (old && !(old.landed && Date.now() - old.began > KEPT)) return old
  const stop = new AbortController()
  const flight: Flight = { sent: 0, began: Date.now(), landed: false, stop, moved: new Set(), done: undefined! }
  const tell = (sent: number) => {
    flight.sent = sent
    for (const f of flight.moved) f()
  }
  flight.done = inTurn(async () => {
    const { untilLanded } = await import('./posting.ts')
    if (stop.signal.aborted) throw new UploadCancelled()
    return untilLanded(target.to, item, token, tell, stop.signal)
  }).then(
    (saved) => {
      flight.landed = true
      tell(item.blob.size)
      return item.media_type ? { ...saved, media_type: item.media_type } : saved
    },
    (e: unknown) => {
      if (mine.get(key) === flight) mine.delete(key)
      throw e
    },
  )
  flight.done.catch((e) => console.debug(`${item.name} did not upload`, e))
  mine.set(key, flight)
  return flight
}

export function dropFile(blob: Blob) {
  for (const f of flights.get(blob)?.values() ?? []) if (!f.landed) f.stop.abort()
}

export async function uploadAll(
  target: Target,
  items: Outgoing[],
  token: string | undefined,
  onState: (s: UploadState) => void,
  signal: AbortSignal,
): Promise<Uploaded[]> {
  const mine = items.map((item) => sendFile(target, item, token))
  const tell = () => onState({ ...startUpload(items), sent: mine.map((f) => f.sent) })
  const cancel = () => items.forEach((item) => dropFile(item.blob))
  for (const f of mine) f.moved.add(tell)
  signal.addEventListener('abort', cancel, { once: true })
  tell()
  try {
    const saved = await Promise.all(mine.map((f) => f.done))
    if (signal.aborted) throw new UploadCancelled()
    return saved
  } finally {
    signal.removeEventListener('abort', cancel)
    for (const f of mine) f.moved.delete(tell)
  }
}
