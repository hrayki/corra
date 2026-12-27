import { createSignal } from 'solid-js'

export function errorText<E>(e: E extends (...args: never[]) => unknown ? never : E): string {
  const text = e instanceof Error ? e.message : typeof e === 'string' ? e : String(e)
  return text
    .replace(/^Error invoking remote method '[^']*': /, '')
    .replace(/^(?:Error: )+/, '')
    .replace(/^[a-z](?=[a-z']* )/, (first) => first.toUpperCase())
}

export type Action = {
  run: (f: () => Promise<unknown>) => Promise<boolean>
  busy: () => boolean
  error: () => string
  fail: (message: string) => void
  clear: () => void
}

export function useAction(report?: (message: string) => void): Action {
  const [busy, setBusy] = createSignal(false)
  const [error, setErrorSignal] = createSignal('')
  const setError = (message: string) => {
    setErrorSignal(message)
    report?.(message)
  }
  return {
    busy,
    error,
    fail: setError,
    clear: () => setError(''),
    async run(f) {
      setError('')
      setBusy(true)
      try {
        await f()
        return true
      } catch (e) {
        setError(errorText(e))
        return false
      } finally {
        setBusy(false)
      }
    },
  }
}
