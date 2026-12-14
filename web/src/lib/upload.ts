export type Uploaded = { name: string; path: string; size: number; media_type?: string; hub_copy?: string }
export type Outgoing = { name: string; blob: Blob; media_type?: string }

export const blobSrc = (sha256: string, mediaType: string) => `/blob/${sha256}?type=${encodeURIComponent(mediaType)}`
export type UploadState = { images: number; files: number; sizes: number[]; done: number; sent: number }

export function startUpload(items: Outgoing[]): UploadState {
  return {
    images: items.filter((i) => i.media_type).length,
    files: items.filter((i) => !i.media_type).length,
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

export class UploadCancelled extends Error {
  constructor() {
    super('Upload cancelled')
  }
}

function post(
  to: string,
  item: Outgoing,
  token: string | undefined,
  onSent: (loaded: number) => void,
  signal: AbortSignal,
): Promise<Uploaded> {
  return new Promise((resolve, reject) => {
    const name = item.name || 'file'
    const xhr = new XMLHttpRequest()
    xhr.open('POST', `${to}?name=${encodeURIComponent(name)}`)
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
      let body: { error?: string; name?: string; path?: string; size?: number; hub_copy?: string } = {}
      try {
        body = JSON.parse(xhr.responseText)
      } catch {}
      if (xhr.status >= 200 && xhr.status < 300 && body.path) {
        const held = body.hub_copy ? { hub_copy: body.hub_copy } : {}
        resolve({ name: body.name ?? name, path: body.path, size: body.size ?? item.blob.size, ...held })
        return
      }
      reject(new Error(body.error ? `Couldn't upload ${name}: ${body.error}` : `Couldn't upload ${name} (${xhr.status})`))
    }
    xhr.send(item.blob)
  })
}

export async function uploadAll(
  to: string,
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
      to,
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
    out.push(item.media_type ? { ...saved, media_type: item.media_type } : saved)
  }
  return out
}
