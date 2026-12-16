import { createSignal } from 'solid-js'

export function errorText(e: unknown): string {
  if (e instanceof Error) return e.message
  return typeof e === 'string' ? e : String(e)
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
