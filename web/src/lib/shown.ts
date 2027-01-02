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

export async function blobOf(file: ImageRef, gone = 'The hub no longer has this file.'): Promise<Blob> {
  const token = deviceToken()
  const r = await fetch(blobSrc(file.sha256, file.media_type), {
    credentials: 'include',
    headers: token ? { authorization: `Bearer ${token}` } : {},
  }).catch(() => {
    throw new Error('The hub can’t be reached.')
  })
  if (!r.ok) throw new Error(r.status === 404 ? gone : 'It didn’t load.')
  return r.blob()
}

export const pageText = async (file: ImageRef) => (await blobOf(file, 'The hub no longer has this page.')).text()
