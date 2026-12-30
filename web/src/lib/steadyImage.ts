import { createEffect, createSignal, on, onCleanup, onMount, untrack } from 'solid-js'
import { authVersion } from './auth'
import { hubConnected } from './state'

const LONGEST_PAUSE = 5 * 60_000

export function steadyImage(wanted: () => string | undefined) {
  const [src, setSrc] = createSignal(untrack(wanted))
  let tries = 0
  let next: ReturnType<typeof setTimeout> | undefined
  const later = () => {
    clearTimeout(next)
    next = setTimeout(look, Math.min(2000 * 2 ** tries, LONGEST_PAUSE))
  }
  const look = () => {
    const from = wanted()
    if (src() || !from?.startsWith('/blob/')) return
    clearTimeout(next)
    const url = `${from}&retry=${++tries}`
    const img = new Image()
    img.onload = () => wanted() === from && setSrc(url)
    img.onerror = () => wanted() === from && later()
    img.src = url
  }
  const fresh = () => {
    tries = 0
    setSrc(wanted())
  }
  createEffect(on(wanted, fresh, { defer: true }))
  createEffect(on([hubConnected, authVersion], look, { defer: true }))
  onMount(() => window.addEventListener('online', look))
  onCleanup(() => {
    clearTimeout(next)
    window.removeEventListener('online', look)
  })
  const failed = () => {
    setSrc(undefined)
    later()
  }
  return { src, failed }
}
