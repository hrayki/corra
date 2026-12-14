import { persistDrafts } from './drafts'
import { desktop } from './bridge'
import { prefs } from './prefs'

const own = (() => {
  const assets = [...document.querySelectorAll('script[src], link[href]')]
    .map((x) => new URL((x as HTMLScriptElement).src || (x as HTMLLinkElement).href, location.href).pathname)
    .filter((p) => p.startsWith('/assets/'))
  return assets.length ? assets.join(' ') : null
})()

export function reloadForUpdate(): boolean {
  if (Date.now() - prefs.reloadedAt.get() < 30_000) return false
  prefs.reloadedAt.set(Date.now())
  void persistDrafts().finally(() => location.reload())
  return true
}

export function checkBuild(theirs: string | undefined) {
  if (desktop()) return
  if (own && theirs && own !== theirs) reloadForUpdate()
}

export function lazyPart<T>(load: () => Promise<T>): () => Promise<T> {
  return () =>
    load().catch((e) => {
      reloadForUpdate()
      throw e
    })
}

window.addEventListener('vite:preloadError', (e) => {
  if (reloadForUpdate()) e.preventDefault()
})
