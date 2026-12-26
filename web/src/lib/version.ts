import { createEffect, createRoot, createSignal } from 'solid-js'
import { isSending, persistDrafts } from './drafts'
import { desktop } from './bridge'
import { build } from './build'
import { prefs } from './prefs'
import { state } from './state'
import { hasUnsentCalls } from './transport'

const [updateAvailable, setUpdateAvailable] = createSignal(false)

export function canReloadForUpdate(): boolean {
  return state.conn === 'open' && updateAvailable() && !hasUnsentCalls() && !isSending()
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
  if (build && theirs && build !== theirs) {
    setUpdateAvailable(true)
    if (!hasUnsentCalls() && !isSending()) reloadForUpdate()
  }
}

export const appSwapped = () => setUpdateAvailable(true)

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
