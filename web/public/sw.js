const ASSET_CACHE = 'corra-assets-v1'
const MAX_ASSETS = 160

self.addEventListener('install', () => self.skipWaiting())
self.addEventListener('activate', (e) =>
  e.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith('corra-assets-') && k !== ASSET_CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  ),
)

async function fetchAsset(request) {
  const cache = await caches.open(ASSET_CACHE)
  const hit = await cache.match(request)
  if (hit) return hit
  const res = await fetch(request)
  if (res.ok) {
    await cache.put(request, res.clone())
    const keys = await cache.keys()
    if (keys.length > MAX_ASSETS) {
      await Promise.all(keys.slice(0, keys.length - MAX_ASSETS).map((k) => cache.delete(k)))
    }
  }
  return res
}

self.addEventListener('fetch', (e) => {
  if (e.request.method !== 'GET') return
  const url = new URL(e.request.url)
  if (url.origin !== self.location.origin || !url.pathname.startsWith('/assets/')) return
  e.respondWith(fetchAsset(e.request))
})

function resetTime(ms) {
  const d = new Date(ms)
  const today = new Date().toDateString() === d.toDateString()
  const time = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
  return today ? time : `${d.toLocaleDateString([], { weekday: 'short' })} ${time}`
}

self.addEventListener('push', (e) => {
  let n = {}
  try {
    n = e.data ? e.data.json() : {}
  } catch {
    n = { body: e.data ? e.data.text() : '' }
  }
  let body = n.body || ''
  if (n.resets_at) body += `. Continues at ${resetTime(n.resets_at)}.`
  const thread = n.thread && n.kind !== 'test' ? n.thread : null
  e.waitUntil(
    self.registration.showNotification(n.title || 'Corra', {
      body,
      tag: thread || 'corra',
      renotify: true,
      icon: '/icon.png',
      data: { hash: thread ? `#/t/${thread}` : '#/' },
    }),
  )
})

self.addEventListener('notificationclick', (e) => {
  e.notification.close()
  const hash = (e.notification.data && e.notification.data.hash) || '#/'
  e.waitUntil(
    (async () => {
      const all = await self.clients.matchAll({ type: 'window', includeUncontrolled: true })
      const mine = all.find((c) => new URL(c.url).origin === self.location.origin)
      if (mine) {
        mine.postMessage({ open: hash })
        return mine.focus()
      }
      return self.clients.openWindow(`/${hash}`)
    })(),
  )
})
