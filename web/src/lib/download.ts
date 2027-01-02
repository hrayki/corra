import { createStore } from 'solid-js/store'
import { desktop, type Downloading } from './bridge'
import { call } from './transport'
import { pushToast, toastHere } from './toast'
import { errorText } from './action'
import { bytes, duration } from './format'
import { threadMachine } from './machines'
import { isLocalThread } from './model'
import { state } from './state'

type Starting = { thread: string; path: string; name: string }
export type Running = Downloading & { left?: number }

const [starting, setStarting] = createStore<Record<string, Starting | undefined>>({})
const [saved, setSaved] = createStore<Record<string, Running | undefined>>({})

const key = (thread: string, path: string) => `${thread}\n${path}`
const threadOf = (id: string) => id.slice(0, id.indexOf('\n'))

export const downloadStarting = (thread: string, path: string) => !!starting[key(thread, path)]
export const downloadOf = (thread: string, path: string) => saved[key(thread, path)]

export const startingIn = (thread: string) => Object.values(starting).filter((s): s is Starting => s?.thread === thread)
export const runningIn = (thread: string) =>
  Object.values(saved).filter((d): d is Running => d?.status === 'running' && threadOf(d.id) === thread)

export const onThisComputer = (thread: string) => !!desktop() && isLocalThread(state, thread)

export function startingLabel(thread: string): string {
  const status = threadMachine(thread)?.status
  return status === 'asleep' || status === 'creating' ? 'Waking the machine…' : 'Starting download…'
}

export function progressLine(d: Running): string {
  if (!d.size) return bytes(d.got)
  const [got, size] = [bytes(d.got), bytes(d.size)]
  const unit = size.slice(size.indexOf(' '))
  const of = `${got.endsWith(unit) ? got.slice(0, -unit.length) : got} of ${size}`
  return d.left === undefined ? of : `${of}, ${duration(d.left)} left`
}

const cards = new Map<string, number>()

export function cardShown(thread: string, path: string): () => void {
  const k = key(thread, path)
  cards.set(k, (cards.get(k) ?? 0) + 1)
  return () => {
    const left = (cards.get(k) ?? 1) - 1
    if (left) cards.set(k, left)
    else cards.delete(k)
  }
}

const began = new Map<string, { at: number; got: number }>()

function follow(next: Downloading) {
  waiting.get(next.id)?.()
  waiting.delete(next.id)
  if (next.status === 'cancelled') {
    began.delete(next.id)
    setSaved(next.id, undefined)
    return
  }
  const now = performance.now()
  const from = began.get(next.id) ?? { at: now, got: next.got }
  if (next.status === 'running') began.set(next.id, from)
  else began.delete(next.id)
  const speed = now - from.at > 1000 ? (next.got - from.got) / (now - from.at) : 0
  const left = next.status === 'running' && next.size && speed > 0 ? (next.size - next.got) / speed : undefined
  const was = saved[next.id]?.status
  setSaved(next.id, { ...next, left })
  if (was !== 'running' || cards.has(next.id)) return
  if (next.status === 'done') pushToast(`${next.name} is in your Downloads folder`, 'info')
  if (next.status === 'failed') pushToast(`${next.name} stopped downloading`)
}

const BEGINS_MS = 15_000
const waiting = new Map<string, () => void>()
const heardOf = (id: string) =>
  new Promise<void>((done) => {
    if (saved[id]?.status === 'running') return done()
    waiting.set(id, done)
    setTimeout(done, BEGINS_MS)
  })

const app = desktop()?.downloads
if (app) {
  app.onChanged(follow)
  void app
    .list()
    .then((list) => list.forEach((d) => d.status !== 'cancelled' && setSaved(d.id, d)))
    .catch((e) => console.warn("couldn't read the downloads", e))
}

export async function download(thread: string, path: string, name = path.split('/').pop() || path) {
  const k = key(thread, path)
  if (starting[k] || saved[k]?.status === 'running') return
  setStarting(k, { thread, path, name })
  const tell = toastHere()
  const mine = starting[k]
  try {
    const { url } = await call({ op: 'prepare_download', thread, path })
    if (starting[k] !== mine) return
    if (app) {
      await app.start({ id: k, url })
      await heardOf(k)
      return
    }
    const a = document.createElement('a')
    a.href = url
    a.download = ''
    document.body.append(a)
    a.click()
    a.remove()
  } catch (e) {
    if (starting[k] === mine) tell(errorText(e))
  } finally {
    if (starting[k] === mine) setStarting(k, undefined)
  }
}

export function cancelDownload(thread: string, path: string) {
  const k = key(thread, path)
  setStarting(k, undefined)
  const tell = toastHere()
  void app?.cancel(k).catch((e) => tell(errorText(e)))
}

async function reveal(how: 'open' | 'show', thread: string, path: string) {
  if (!app) return
  const tell = toastHere()
  const file = onThisComputer(thread) ? { path } : { id: key(thread, path) }
  const problem = await app[how](file).catch(errorText)
  if (problem) tell(problem)
}

export const openFile = (thread: string, path: string) => reveal('open', thread, path)
export const showFile = (thread: string, path: string) => reveal('show', thread, path)
export const opensHere = async (path: string) => (await app?.opens(path)) ?? false
