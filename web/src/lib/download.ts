import { createStore } from 'solid-js/store'
import { call } from './transport'
import { pushToast } from './toast'
import { errorText } from './action'
import { threadMachine } from './machines'

type Starting = { thread: string; path: string; name: string }

const [starting, setStarting] = createStore<Record<string, Starting | undefined>>({})

const key = (thread: string, path: string) => `${thread}\n${path}`

export const downloadStarting = (thread: string, path: string) => !!starting[key(thread, path)]

export const startingIn = (thread: string) => Object.values(starting).filter((s): s is Starting => s?.thread === thread)

export function startingLabel(thread: string): string {
  const status = threadMachine(thread)?.status
  return status === 'asleep' || status === 'creating' ? 'Waking the machine…' : 'Starting download…'
}

export async function download(thread: string, path: string, name = path.split('/').pop() || path) {
  const k = key(thread, path)
  if (starting[k]) return
  setStarting(k, { thread, path, name })
  try {
    const { url } = await call({ op: 'prepare_download', thread, path })
    const a = document.createElement('a')
    a.href = url
    a.download = ''
    document.body.append(a)
    a.click()
    a.remove()
  } catch (e) {
    pushToast(errorText(e))
  } finally {
    setStarting(k, undefined)
  }
}
