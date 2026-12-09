export type Uploaded = { name: string; path: string; size: number; media_type?: string }
export type Outgoing = { name: string; blob: Blob; image: boolean }
export type UploadState = { images: number; files: number; sizes: number[]; done: number; sent: number }

export function startUpload(items: Outgoing[]): UploadState {
  return {
    images: items.filter((i) => i.image).length,
    files: items.filter((i) => !i.image).length,
    sizes: items.map((i) => i.blob.size),
    done: 0,
    sent: 0,
  }
}

export function sentOf(s: UploadState, index: number, loaded: number): UploadState {
  return { ...s, done: index, sent: Math.min(loaded, s.sizes[index] ?? 0) }
}

export function percent(s: UploadState): number {
  const total = s.sizes.reduce((a, b) => a + b, 0)
  if (!total) return s.done >= s.sizes.length ? 100 : 0
  const before = s.sizes.slice(0, s.done).reduce((a, b) => a + b, 0)
  return Math.min(100, Math.floor(((before + s.sent) / total) * 100))
}

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`

export function uploadLabel(s: UploadState): string {
  const parts = [...(s.images ? [count(s.images, 'image', 'images')] : []), ...(s.files ? [count(s.files, 'file', 'files')] : [])]
  return `Uploading ${parts.join(' and ')} · ${percent(s)}%`
}

const EXT: Record<string, string> = { 'image/jpeg': 'jpg', 'image/svg+xml': 'svg' }

export function imageBlob(media_type: string, data: string, n: number): Outgoing {
  const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0))
  const ext = EXT[media_type] ?? media_type.split('/')[1]?.replace(/[^a-z0-9]/g, '') ?? 'img'
  return { name: `image-${n}.${ext || 'img'}`, blob: new Blob([bytes], { type: media_type }), image: true }
}

export class UploadCancelled extends Error {
  constructor() {
    super('Upload cancelled')
  }
}

function post(
  thread: string,
  item: Outgoing,
  token: string | undefined,
  onSent: (loaded: number) => void,
  signal: AbortSignal,
): Promise<Uploaded> {
  return new Promise((resolve, reject) => {
    const name = item.name || 'file'
    const xhr = new XMLHttpRequest()
    xhr.open('POST', `/upload/${encodeURIComponent(thread)}?name=${encodeURIComponent(name)}`)
    if (token) xhr.setRequestHeader('authorization', `Bearer ${token}`)
    xhr.upload.onprogress = (e) => onSent(e.loaded)
    const abort = () => xhr.abort()
    signal.addEventListener('abort', abort, { once: true })
    const done = () => signal.removeEventListener('abort', abort)
    xhr.onabort = () => {
      done()
      reject(new UploadCancelled())
    }
    xhr.onerror = () => {
      done()
      reject(new Error(`Couldn't upload ${name}: the connection to the hub dropped`))
    }
    xhr.onload = () => {
      done()
      let body: { error?: string; name?: string; path?: string; size?: number } = {}
      try {
        body = JSON.parse(xhr.responseText)
      } catch {}
      if (xhr.status >= 200 && xhr.status < 300 && body.path) {
        resolve({ name: body.name ?? name, path: body.path, size: body.size ?? item.blob.size })
        return
      }
      reject(new Error(body.error ? `Couldn't upload ${name}: ${body.error}` : `Couldn't upload ${name} (${xhr.status})`))
    }
    xhr.send(item.blob)
  })
}

export async function uploadAll(
  thread: string,
  items: Outgoing[],
  token: string | undefined,
  onState: (s: UploadState) => void,
  signal: AbortSignal,
): Promise<Uploaded[]> {
  let state = startUpload(items)
  onState(state)
  const out: Uploaded[] = []
  for (const [i, item] of items.entries()) {
    if (signal.aborted) throw new UploadCancelled()
    const saved = await post(
      thread,
      item,
      token,
      (loaded) => {
        state = sentOf(state, i, loaded)
        onState(state)
      },
      signal,
    )
    state = sentOf(state, i + 1, 0)
    onState(state)
    out.push(item.image ? { ...saved, media_type: item.blob.type } : saved)
  }
  return out
}
