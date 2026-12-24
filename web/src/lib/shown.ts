import type { ImageRef } from '../proto/ImageRef'
import { deviceToken } from './auth'
import { blobSrc } from './upload'

export const TALLEST = 640
const SHORTEST = 48
const UNKNOWN = 320

const heights = new Map<string, number>()

export const heightOf = (sha256: string) => heights.get(sha256) ?? UNKNOWN

export function keepHeight(sha256: string, said: unknown): number | undefined {
  if (typeof said !== 'number' || !Number.isFinite(said)) return
  const height = Math.min(TALLEST, Math.max(SHORTEST, Math.ceil(said)))
  heights.set(sha256, height)
  return height
}

export const isPage = (file: ImageRef) => file.media_type === 'text/html'

export async function pageText(file: ImageRef): Promise<string> {
  const token = deviceToken()
  const r = await fetch(blobSrc(file.sha256, file.media_type), {
    credentials: 'include',
    headers: token ? { authorization: `Bearer ${token}` } : {},
  })
  if (!r.ok) throw new Error(r.status === 404 ? 'The hub no longer has this page.' : "The page didn't load.")
  return r.text()
}
