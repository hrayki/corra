import { createEffect, createRoot, createSignal } from 'solid-js'
import { isSending, persistDrafts } from './drafts'
import { desktop } from './bridge'
import { prefs } from './prefs'
import { state } from './state'
import { hasUnsentCalls } from './transport'

const own = (() => {
  const assets = [...document.querySelectorAll('script[src], link[href]')]
    .map((x) => new URL((x as HTMLScriptElement).src || (x as HTMLLinkElement).href, location.href).pathname)
    .filter((p) => p.startsWith('/assets/'))
  return assets.length ? assets.join(' ') : null
})()

const [updateAvailable, setUpdateAvailable] = createSignal(false)

export function canReloadForUpdate(): boolean {
  return !desktop() && state.conn === 'open' && updateAvailable() && !hasUnsentCalls() && !isSending()
}

export function reloadForUpdate(): boolean {
  if (Date.now() - prefs.reloadedAt.get() < 30_000) return false
  prefs.reloadedAt.set(Date.now())
  void persistDrafts().finally(() => location.reload())
  return true
}

createRoot(() => {
  createEffect(() => {
    if (!canReloadForUpdate()) return
    queueMicrotask(() => {
      if (canReloadForUpdate()) reloadForUpdate()
    })
  })
})

export function checkBuild(theirs: string | undefined) {
  if (desktop()) return
  if (own && theirs && own !== theirs) {
    setUpdateAvailable(true)
    if (!hasUnsentCalls() && !isSending()) reloadForUpdate()
  }
}

export function lazyPart<T>(load: () => Promise<T>): () => Promise<T> {
  return () =>
    load().catch((e) => {
      if (canReloadForUpdate()) reloadForUpdate()
      throw e
    })
}

window.addEventListener('vite:preloadError', (e) => {
  if (canReloadForUpdate() && reloadForUpdate()) e.preventDefault()
})
