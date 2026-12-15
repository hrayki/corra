import { createStore } from 'solid-js/store'
import { call } from './transport'
import { pushToast } from './toast'
import { errorText } from './action'
import { threadMachine } from './machines'

const [starting, setStarting] = createStore<Record<string, true | undefined>>({})

const key = (thread: string, path: string) => `${thread}\n${path}`

export const downloadStarting = (thread: string, path: string) => !!starting[key(thread, path)]

export function startingLabel(thread: string): string {
  const status = threadMachine(thread)?.status
  return status === 'asleep' || status === 'creating' ? 'Waking the machine…' : 'Starting download…'
}

export async function download(thread: string, path: string) {
  const k = key(thread, path)
  if (starting[k]) return
  setStarting(k, true)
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
