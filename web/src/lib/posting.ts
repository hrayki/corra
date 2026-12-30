import { desktop } from './bridge.ts'
import { UploadCancelled, type Outgoing, type Uploaded } from './uploaded.ts'

class Dropped extends Error {}

const TRIES = 4
const AGAIN_AFTER_MS = 1000
const PASSES = new Set([408, 429, 502, 503])

function beforeTrying(again: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const over = new AbortController()
    const go = () => {
      if (!navigator.onLine) return
      over.abort()
      resolve()
    }
    const timer = setTimeout(
      () => {
        window.addEventListener('online', go, { signal: over.signal })
        go()
      },
      AGAIN_AFTER_MS * 2 ** (again - 1),
    )
    signal.addEventListener(
      'abort',
      () => {
        clearTimeout(timer)
        over.abort()
        reject(new UploadCancelled())
      },
      { signal: over.signal },
    )
  })
}

type Post = (
  to: string,
  item: Outgoing,
  token: string | undefined,
  onSent: (loaded: number) => void,
  signal: AbortSignal,
) => Promise<Uploaded>

const nameOf = (item: Outgoing) => item.name || 'file'
const addressOf = (to: string, item: Outgoing) => `${to}?name=${encodeURIComponent(nameOf(item))}`
const dropped = (item: Outgoing) =>
  new Dropped(`Couldn't upload ${nameOf(item)}: the connection to the hub dropped. Send it again once it's back.`)

const HUB_GONE = 504

function landed(item: Outgoing, status: number, answer: string): Uploaded {
  if (status === HUB_GONE) throw dropped(item)
  const name = nameOf(item)
  let body: { error?: string; name?: string; path?: string; size?: number; hub_copy?: string } = {}
  try {
    body = JSON.parse(answer)
  } catch (e) {
    console.debug(`the answer to ${name} was no JSON`, e)
  }
  if (status >= 200 && status < 300 && body.path) {
    const held = body.hub_copy ? { hub_copy: body.hub_copy } : {}
    return { name: body.name ?? name, path: body.path, size: body.size ?? item.blob.size, ...held }
  }
  if (body.error) throw new Error(`Couldn't upload ${name}: ${body.error}`)
  throw new (PASSES.has(status) ? Dropped : Error)(`Couldn't upload ${name} (${status})`)
}

const posted: Post = (to, item, token, onSent, signal) =>
  new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest()
    xhr.open('POST', addressOf(to, item))
    if (token) xhr.setRequestHeader('authorization', `Bearer ${token}`)
    xhr.upload.onprogress = (e) => onSent(e.loaded)
    const abort = () => xhr.abort()
    signal.addEventListener('abort', abort, { once: true })
    xhr.onloadend = () => signal.removeEventListener('abort', abort)
    xhr.onabort = () => reject(new UploadCancelled())
    xhr.onerror = () => reject(dropped(item))
    xhr.onload = () => {
      try {
        resolve(landed(item, xhr.status, xhr.responseText))
      } catch (e) {
        reject(e)
      }
    }
    xhr.send(item.blob)
  })

const TOLD_EVERY_MS = 50

const streamed: Post = async (to, item, token, onSent, signal) => {
  let sent = 0
  let told = 0
  const counted = new TransformStream<Uint8Array<ArrayBuffer>, Uint8Array<ArrayBuffer>>({
    transform(part, on) {
      sent += part.byteLength
      if (performance.now() - told > TOLD_EVERY_MS) {
        told = performance.now()
        onSent(sent)
      }
      on.enqueue(part)
    },
  })
  const init: RequestInit & { duplex: 'half' } = {
    method: 'POST',
    headers: { 'x-corra-size': String(item.blob.size), ...(token ? { authorization: `Bearer ${token}` } : {}) },
    body: item.blob.stream().pipeThrough(counted),
    duplex: 'half',
    signal,
  }
  const answer = await fetch(addressOf(to, item), init)
    .then(async (r) => [r.status, await r.text()] as const)
    .catch((e: unknown) => {
      console.debug('an upload ended', e)
      throw signal.aborted ? new UploadCancelled() : dropped(item)
    })
  return landed(item, ...answer)
}

const post = desktop() ? streamed : posted

export const untilLanded: Post = async (to, item, token, onSent, signal) => {
  for (let tries = 1; ; tries++) {
    try {
      return await post(to, item, token, onSent, signal)
    } catch (e) {
      if (!(e instanceof Dropped) || tries === TRIES) throw e
      onSent(0)
      await beforeTrying(tries, signal)
    }
  }
}
