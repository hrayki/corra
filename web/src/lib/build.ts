export const build: string | null = (() => {
  if (typeof document === 'undefined') return null
  const assets = [...document.querySelectorAll('script[src], link[href]')]
    .map((x) => new URL((x as HTMLScriptElement).src || (x as HTMLLinkElement).href, location.href).pathname)
    .filter((p) => p.startsWith('/assets/'))
  return assets.length ? assets.join(' ') : null
})()
