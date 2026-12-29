import { createSignal, untrack } from 'solid-js'

export function errorText<E>(e: E extends (...args: never[]) => unknown ? never : E): string {
  const text = e instanceof Error ? e.message : typeof e === 'string' ? e : String(e)
  return text
    .replace(/^Error invoking remote method '[^']*': /, '')
    .replace(/^(?:Error: )+/, '')
    .replace(/^[a-z](?=[a-z']* )/, (first) => first.toUpperCase())
}

export type Action = {
  run: (f: () => Promise<unknown>) => Promise<boolean>
  runEach: (f: () => Promise<unknown>) => Promise<boolean>
  busy: () => boolean
  error: () => string
  fail: (message: string) => void
  clear: () => void
}

export function useAction(report?: (message: string) => void): Action {
  const [running, setRunning] = createSignal(0)
  const busy = () => running() > 0
  const [error, setErrorSignal] = createSignal('')
  const setError = (message: string) => {
    setErrorSignal(message)
    report?.(message)
  }
  const runEach = async (f: () => Promise<unknown>) => {
    setError('')
    setRunning((n) => n + 1)
    try {
      await f()
      return true
    } catch (e) {
      setError(errorText(e))
      return false
    } finally {
      setRunning((n) => n - 1)
    }
  }
  return {
    busy,
    error,
    fail: setError,
    clear: () => setError(''),
    run: async (f) => !untrack(busy) && runEach(f),
    runEach,
  }
}
