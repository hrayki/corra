const ASSET_CACHE = 'corra-assets-v1'
const MAX_ASSETS = 160

const PAGE_CACHE = 'corra-page-v1'
const PAGE_WAIT_MS = 4000
const LOGO = '/favicon.svg'

self.addEventListener('install', (e) => {
  self.skipWaiting()
  e.waitUntil(
    fetch('/')
      .then((res) => (isPage(res) ? keepPage(res) : undefined))
      .catch((err) => console.warn("couldn't keep the page for offline", err)),
  )
})
self.addEventListener('activate', (e) =>
  e.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys.filter((k) => /^corra-(assets|page)-/.test(k) && k !== ASSET_CACHE && k !== PAGE_CACHE).map((k) => caches.delete(k)),
        ),
      )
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

async function keepPage(page) {
  const html = await page.clone().text()
  await Promise.all([...html.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map(([, asset]) => fetchAsset(new Request(asset))))
  const cache = await caches.open(PAGE_CACHE)
  await cache.add(LOGO)
  await cache.put('/', page)
}

const isPage = (res) => res.ok && !res.redirected && !!res.headers.get('content-type')?.startsWith('text/html')

async function openPage(e) {
  const fresh = fetch(e.request).then((res) => {
    if (isPage(res)) e.waitUntil(keepPage(res.clone()))
    return res
  })
  e.waitUntil(fresh.catch(() => undefined))
  const kept = await (await caches.open(PAGE_CACHE)).match('/')
  if (!kept) return fresh
  const slow = new Promise((resolve) => setTimeout(resolve, PAGE_WAIT_MS))
  const res = await Promise.race([fresh, slow]).catch(() => undefined)
  return res && res.status < 500 ? res : kept
}

self.addEventListener('fetch', (e) => {
  if (e.request.method !== 'GET') return
  const url = new URL(e.request.url)
  if (url.origin !== self.location.origin) return
  if (url.pathname.startsWith('/assets/')) e.respondWith(fetchAsset(e.request))
  else if (url.pathname === LOGO) e.respondWith(fetch(e.request).catch(async () => (await caches.match(LOGO)) ?? Response.error()))
  else if (url.pathname === '/' && e.request.mode === 'navigate') e.respondWith(openPage(e))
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
