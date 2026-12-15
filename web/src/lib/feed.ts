import { batch } from 'solid-js'
import { produce, reconcile } from 'solid-js/store'
import type { HubToApp } from '../proto/HubToApp'
import type { InputPart } from '../proto/InputPart'
import type { ItemBody } from '../proto/ItemBody'
import type { StoredEvent } from '../proto/StoredEvent'
import { hubOrigin } from './auth'
import { cacheScope, deleteCachedThread, loadCachedThread, saveCachedThread } from './cache'
import * as model from './model'
import type { DraftRestore } from './model'
import { setState, state } from './state'
import { buildView, emptyView, patchItemDetail } from './timeline'
import { call } from './transport'

const TAIL = 4
const STOP_RETURNS = 60_000
const CACHE_SAVE_MS = 250
const CACHE_INITIAL_SAVE_MS = 80

const raw = new Map<string, StoredEvent[]>()
const subscribed = new Set<string>()
const subSent = new Set<string>()
const subInFlight = new Set<string>()
const subGen = new Map<string, number>()
const hydrating = new Map<string, Promise<void>>()
const persistTimers = new Map<string, ReturnType<typeof setTimeout>>()
const catching = new Map<string, StoredEvent[]>()
const stoppedAt = new Map<string, number>()
let pendingId = 0

export function eventTag(e: StoredEvent): string {
  switch (e.kind) {
    case 'session':
      return `${e.ts}:session:${e.session_id}`
    case 'turn_started':
      return `${e.ts}:turn_started:${e.turn}`
    case 'item_started':
      return `${e.ts}:item_started:${e.turn}:${e.item.id}`
    case 'item_completed':
      return `${e.ts}:item_completed:${e.turn}:${e.item.id}`
    case 'request':
      return `${e.ts}:request:${e.turn}:${e.id}`
    case 'request_resolved':
      return `${e.ts}:request_resolved:${e.id}`
    case 'turn_completed':
      return `${e.ts}:turn_completed:${e.turn}:${e.outcome}`
    case 'settings_changed':
      return `${e.ts}:settings_changed`
    case 'checkpoint':
      return `${e.ts}:checkpoint:${e.turn}`
    case 'status':
      return `${e.ts}:status`
    case 'compacted':
      return `${e.ts}:compacted:${e.trigger ?? ''}`
    case 'notice':
      return `${e.ts}:notice:${e.level}:${Array.from(e.text).slice(0, 32).join('')}`
    case 'unread':
      return `${e.ts}:unread:${e.item}`
  }
}

function scheduleSave(thread: string, immediate = false) {
  const prev = persistTimers.get(thread)
  if (prev !== undefined) clearTimeout(prev)
  persistTimers.set(
    thread,
    setTimeout(
      () => {
        persistTimers.delete(thread)
        const list = raw.get(thread)
        if (!list) return
        void saveCachedThread(cacheScope(hubOrigin()), thread, list, state.earlier[thread] ?? null)
      },
      immediate ? CACHE_INITIAL_SAVE_MS : CACHE_SAVE_MS,
    ),
  )
}

export function dropThreadCache(thread: string) {
  const prev = persistTimers.get(thread)
  if (prev !== undefined) {
    clearTimeout(prev)
    persistTimers.delete(thread)
  }
  raw.delete(thread)
  void deleteCachedThread(cacheScope(hubOrigin()), thread)
}

function transportReady(id: string): boolean {
  return state.conn === 'open' || (model.isLocalThread(state, id) && state.local.connected)
}

function hydrateThread(id: string) {
  if (raw.has(id) || hydrating.has(id)) return
  const p = loadCachedThread(cacheScope(hubOrigin()), id)
    .then((cached) => {
      if (!cached || raw.has(id) || !subscribed.has(id)) return
      showHistory(id, cached.events, cached.earlier, false)
    })
    .finally(() => hydrating.delete(id))
  hydrating.set(id, p)
}

export const eventsOf = (id: string) => raw.get(id) ?? []

export function addPending(thread: string, parts: InputPart[], queued = false, client?: string) {
  const id = ++pendingId
  setState('pending', thread, (l) => [...(l ?? []), { id, parts, queued, client }])
  return id
}

export function settlePending(thread: string, id: number, queued: boolean) {
  if (queued) dropPending(thread, id)
  else setState('pending', thread, (l) => (l ?? []).map((p) => (p.id === id ? { ...p, queued: false } : p)))
}

export function dropPending(thread: string, id: number) {
  setState(produce((s) => model.dropPending(s, thread, id)))
}

export function restoreDraft(thread: string, texts: string[], replace = false) {
  setState(produce((s) => model.restoreDraft(s, thread, texts, replace)))
}

export function takeRestored(thread: string): DraftRestore | null {
  const cur = state.restore[thread]
  if (!cur?.texts.length) return null
  setState('restore', thread, undefined)
  return cur
}

export async function stopThread(thread: string) {
  stoppedAt.set(thread, Date.now())
  const { unsent } = await call({ op: 'interrupt', thread })
  restoreDraft(
    thread,
    unsent.map((q) => model.textOf(q.input)),
  )
}

function returnUnread(thread: string, fresh: StoredEvent[]) {
  const at = stoppedAt.get(thread)
  if (!at) return
  if (Date.now() - at > STOP_RETURNS) {
    stoppedAt.delete(thread)
    return
  }
  const v = state.views[thread]
  if (!v) return
  const texts: string[] = []
  for (const e of fresh) {
    if (e.kind === 'turn_completed') stoppedAt.delete(thread)
    if (e.kind !== 'unread' || e.ts < at) continue
    for (const t of v.turns) {
      if (`${t.id}:input` === e.item) texts.push(model.textOf(t.input))
      for (const x of t.entries)
        if (x.type === 'item' && x.item.id === e.item && x.item.body.type === 'user_message') texts.push(model.textOf(x.item.body.content))
    }
  }
  restoreDraft(thread, texts)
}

function addEvents(thread: string, events: StoredEvent[]) {
  const list = raw.get(thread) ?? []
  let last = list.length ? list[list.length - 1].seq : 0
  const fresh: StoredEvent[] = []
  for (const e of events) {
    if (e.seq <= last) continue
    last = e.seq
    fresh.push(e)
  }
  if (!fresh.length) return
  const seen = model.userMessages(list)
  list.push(...fresh)
  raw.set(thread, list)
  setState(produce((s) => model.takeEvents(s, thread, seen, fresh)))
  returnUnread(thread, fresh)
  scheduleSave(thread)
}

function showHistory(thread: string, events: StoredEvent[], from: number | null, persist = true) {
  raw.set(thread, events)
  const hadTurn = events.some((e) => e.kind === 'turn_started' || (e.kind === 'item_completed' && e.item.type === 'user_message'))
  batch(() => {
    setState('views', thread, reconcile(buildView(events, from !== null), { key: 'id', merge: true }))
    setState('earlier', thread, from)
    setState('loading', thread, false)
    if (hadTurn && state.pending[thread]?.length) setState('pending', thread, (l) => (l ?? []).filter((p) => p.queued))
  })
  if (persist) scheduleSave(thread, true)
}

async function subscribe(id: string) {
  if (subSent.has(id)) return
  subSent.add(id)
  const pending = hydrating.get(id)
  if (pending) await pending
  if (!subscribed.has(id)) {
    subSent.delete(id)
    return
  }
  const gen = (subGen.get(id) ?? 0) + 1
  subGen.set(id, gen)
  if (!raw.has(id)) setState('loading', id, true)
  catching.set(id, [])
  subInFlight.add(id)
  const lastEv = raw.get(id)?.at(-1)
  const after = lastEv?.seq ?? 0
  const afterTag = lastEv ? eventTag(lastEv) : undefined
  void call({ op: 'subscribe', thread: id, after_seq: after, tail: TAIL, after_tag: afterTag })
    .then(() => {
      if (subGen.get(id) !== gen) return
      const caught = catching.get(id)
      catching.delete(id)
      if (!caught) return
      if (caught.length)
        addEvents(
          id,
          caught.sort((a, b) => a.seq - b.seq),
        )
      else if (!raw.has(id)) showHistory(id, [], null, false)
    })
    .catch((e) => {
      if (subGen.get(id) !== gen) return
      console.warn(`couldn't subscribe to ${id}`, e)
      catching.delete(id)
      subSent.delete(id)
    })
    .finally(() => {
      if (subGen.get(id) !== gen) return
      subInFlight.delete(id)
      setState('loading', id, false)
    })
}

export function resubscribe(which: (thread: string, loaded: boolean) => boolean) {
  for (const t of subscribed) {
    if (!which(t, !!raw.get(t)?.length)) continue
    subSent.delete(t)
    void subscribe(t)
  }
}

export function receiveFeed(m: Extract<HubToApp, { t: 'events' | 'window' | 'reset' }>) {
  switch (m.t) {
    case 'reset':
      dropThreadCache(m.thread)
      raw.set(m.thread, [])
      if (catching.has(m.thread)) catching.set(m.thread, [])
      setState('views', m.thread, emptyView())
      setState('earlier', m.thread, null)
      if (!subInFlight.has(m.thread)) {
        subSent.delete(m.thread)
        if (subscribed.has(m.thread) && transportReady(m.thread)) void subscribe(m.thread)
      }
      return
    case 'events':
      if (catching.has(m.thread)) catching.get(m.thread)!.push(...m.events)
      else addEvents(m.thread, m.events)
      return
    case 'window': {
      const winLast = m.events.at(-1)?.seq ?? 0
      const newer = (raw.get(m.thread) ?? []).filter((e) => e.seq > winLast)
      showHistory(m.thread, newer.length ? [...m.events, ...newer] : [...m.events], m.earlier ? m.from_seq : null)
      return
    }
  }
}

export function openThread(id: string) {
  if (subscribed.has(id)) return
  subscribed.add(id)
  hydrateThread(id)
  if (transportReady(id)) {
    void subscribe(id)
    return
  }
  if (!raw.has(id)) {
    const wait = hydrating.get(id)
    if (wait) {
      void wait.then(() => {
        if (subscribed.has(id) && !raw.has(id) && !state.views[id]) setState('loading', id, true)
      })
    } else {
      setState('loading', id, true)
    }
  }
}

export function closeThread(id: string) {
  if (!subscribed.delete(id)) return
  subGen.set(id, (subGen.get(id) ?? 0) + 1)
  catching.delete(id)
  subInFlight.delete(id)
  const wasSent = subSent.delete(id)
  if (wasSent && transportReady(id)) {
    void call({ op: 'unsubscribe', thread: id }).catch((e) => console.warn(`couldn't unsubscribe from ${id}`, e))
  }
}

const fetchingDetail = new Map<string, Promise<void>>()

export function loadItemDetail(thread: string, itemId: string, seq: number): Promise<void> {
  const key = `${thread}:${seq}`
  const existing = fetchingDetail.get(key)
  if (existing) return existing
  const p = (async () => {
    const full = await call({ op: 'event_detail', thread, seq })
    if (full.kind !== 'item_completed' && full.kind !== 'item_started') return
    const list = raw.get(thread)
    if (list) {
      const idx = list.findIndex((e) => e.seq === seq)
      if (idx >= 0) list[idx] = full
    }
    const { id: _id, parent: _parent, ...rest } = full.item
    const body = rest as ItemBody
    if (state.views[thread])
      setState(
        'views',
        thread,
        produce((v) => {
          patchItemDetail(v, itemId, body)
        }),
      )
  })().finally(() => fetchingDetail.delete(key))
  fetchingDetail.set(key, p)
  return p
}

const fetching = new Map<string, Promise<void>>()

export function loadEarlier(id: string, toSeq?: number): Promise<void> {
  const busy = fetching.get(id)
  if (busy) return toSeq === undefined ? busy : busy.then(() => loadEarlier(id, toSeq))
  const from = state.earlier[id]
  if (from == null) return Promise.resolve()
  const load = (async () => {
    const r = await call({
      op: 'earlier',
      thread: id,
      before_seq: from,
      to_seq: toSeq,
    })
    if (state.earlier[id] !== from) return
    const have = raw.get(id) ?? []
    const seen = new Set(have.map((e) => e.seq))
    const merged = [...r.events.filter((e) => !seen.has(e.seq)), ...have].sort((a, b) => a.seq - b.seq)
    showHistory(id, merged, r.earlier ? r.from_seq : null)
  })().finally(() => fetching.delete(id))
  fetching.set(id, load)
  return load
}

export const loadingEarlier = (id: string) => fetching.get(id)

export function findIn(id: string, query: string) {
  return call({ op: 'find', thread: id, query })
}
