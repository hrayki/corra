import { createSignal } from 'solid-js'

export type ToastItem = {
  id: number
  tone: 'error' | 'info'
  message: string
}

let nextToast = 1
const [toasts, setToasts] = createSignal<ToastItem[]>([])

export { toasts }

export function pushToast(message: string, tone: 'error' | 'info' = 'error') {
  const id = nextToast++
  setToasts((list) => [...list.slice(-3), { id, tone, message }])
  window.setTimeout(() => dismissToast(id), tone === 'error' ? 6000 : 3500)
}

export function dismissToast(id: number) {
  setToasts((list) => list.filter((t) => t.id !== id))
}
