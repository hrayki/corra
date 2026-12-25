import { batch, createComputed, createMemo, createSignal, on, untrack } from 'solid-js'
import { createStore, reconcile, type SetStoreFunction } from 'solid-js/store'
import { atHand, keepAnswer, onDisk, type Answer } from './answers'
import { hubOrigin } from './auth'
import { cacheScope } from './cache'

type Asked = { [part: string]: unknown; thread?: string }

const keyOf = (name: string, asked: Asked) => `${cacheScope(hubOrigin())}|${asked.thread ?? ''}|${name}|${JSON.stringify(asked)}`

export function keep(name: string, asked: Asked, value: unknown) {
  keepAnswer(keyOf(name, asked), JSON.stringify(value ?? null))
}

export async function recall<T>(name: string, asked: Asked): Promise<{ value: T; at: number } | undefined> {
  const key = keyOf(name, asked)
  const answer = atHand(key) ?? (await onDisk(key))
  return answer && { value: JSON.parse(answer.text) as T, at: answer.at }
}

export type Kept<T> = {
  value: () => T | undefined
  at: () => number | undefined
  error: () => unknown
  asking: () => boolean
  ask: () => Promise<void>
  set: (value: T) => void
}

type Shown<T> = { v: T; at: number }

export function createKept<S extends Asked, T>(
  name: string,
  source: () => S | null | undefined | false,
  fetch: (asked: S) => Promise<T>,
  opts: { when?: () => boolean; again?: () => unknown; rows?: string } = {},
): Kept<T> {
  const wanted = createMemo(
    () => {
      const asked = source()
      return asked ? { asked, key: keyOf(name, asked) } : undefined
    },
    undefined,
    { equals: (a, b) => a?.key === b?.key },
  )
  const [shown, setShown] = createSignal<[Shown<T>, SetStoreFunction<Shown<T>>] | undefined>()
  const [error, setError] = createSignal<unknown>()
  const [asking, setAsking] = createSignal(false)
  let text: string | undefined
  let turn = 0

  const show = (answer: Answer) => {
    const now = untrack(shown)
    if (now && text === answer.text) return now[1]('at', answer.at)
    text = answer.text
    const v = JSON.parse(answer.text) as T
    if (now) batch(() => (now[1]('v', reconcile(v, { key: opts.rows })), now[1]('at', answer.at)))
    else setShown(createStore({ v, at: answer.at }))
  }

  const ask = async () => {
    const w = untrack(wanted)
    if (!w) return
    const mine = ++turn
    setAsking(true)
    try {
      const answer = keepAnswer(w.key, JSON.stringify((await fetch(w.asked)) ?? null))
      if (mine === turn) batch(() => (show(answer), setError(undefined)))
    } catch (e) {
      if (mine === turn) setError(() => e)
    } finally {
      if (mine === turn) setAsking(false)
    }
  }

  createComputed(
    on(wanted, (w) => {
      turn++
      text = undefined
      setShown(undefined)
      setError(undefined)
      setAsking(false)
      if (!w) return
      const answer = atHand(w.key)
      if (answer) return show(answer)
      void onDisk(w.key).then((late) => {
        if (late && untrack(wanted) === w && !untrack(shown)) show(late)
      })
    }),
  )
  createComputed(
    on([wanted, () => opts.when?.() ?? true, () => opts.again?.()], ([w, may]) => {
      if (w && may) void ask()
    }),
  )

  return {
    value: () => shown()?.[0].v ?? undefined,
    at: () => shown()?.[0].at,
    error,
    asking,
    ask,
    set: (value) => {
      const w = untrack(wanted)
      if (!w) return
      turn++
      setAsking(false)
      show(keepAnswer(w.key, JSON.stringify(value)))
    },
  }
}
