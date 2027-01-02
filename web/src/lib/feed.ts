import { batch } from 'solid-js'
import { produce, reconcile, unwrap } from 'solid-js/store'
import type { HubToApp } from '../proto/HubToApp'
import type { InputPart } from '../proto/InputPart'
import type { Queued } from '../proto/Queued'
import type { ItemBody } from '../proto/ItemBody'
import type { StoredEvent } from '../proto/StoredEvent'
import type { FoldBlock } from '../proto/FoldBlock'
import { hubOrigin } from './auth'
import { cacheScope, deleteCachedThread, loadCachedThread, saveCachedThread } from './cache'
import * as model from './model'
import type { DraftRestore } from './model'
import { setState, state } from './state'
import { buildView, emptyView, foldKey, patchItemDetail, type FoldView, type ItemView, type ThreadView } from './timeline'
import { call } from './transport'

const TAIL = 4
const CACHE_SAVE_MS = 250
const CACHE_INITIAL_SAVE_MS = 80

const LINGERS_MS = 30_000
const WARM_MS = 5_000
const EARLY = 10

const raw = new Map<string, StoredEvent[]>()
const onScreen = new Set<string>()
const leaving = new Map<string, ReturnType<typeof setTimeout>>()
const foldBlocks = new Map<string, FoldBlock[]>()
const folding = new Map<string, Promise<void>>()
const subscribed = new Set<string>()
const subSent = new Set<string>()
const subInFlight = new Set<string>()
const resetInFlight = new Set<string>()
const subGen = new Map<string, number>()
const hydrating = new Map<string, Promise<void>>()
const persistTimers = new Map<string, ReturnType<typeof setTimeout>>()
const catching = new Map<string, StoredEvent[]>()
const hadBack = new Set<string>()
const stopped = new Map<string, { after: number; ended: boolean }>()
const sentDuring = new Map<number, number>()
let pendingId = 0
let connects = 0

function trim(keep?: string) {
  for (const [thread] of raw) {
    if (raw.size <= 16) break
    if (thread === keep || subscribed.has(thread) || [...folding.keys()].some((k) => k.startsWith(thread + ':'))) continue
    const timer = persistTimers.get(thread)
    if (timer) {
      clearTimeout(timer)
      persistTimers.delete(thread)
      saveNow(thread)
    }
    raw.delete(thread)
    foldBlocks.delete(thread)
    setState(
      produce((s) => {
        delete s.views[thread]
        delete s.earlier[thread]
      }),
    )
  }
}

function saveNow(thread: string) {
  const list = raw.get(thread)
  if (!list) return
  void saveCachedThread(cacheScope(hubOrigin()), thread, list, state.earlier[thread] ?? null, foldBlocks.get(thread) ?? [])
}

function scheduleSave(thread: string, immediate = false) {
  const prev = persistTimers.get(thread)
  if (prev !== undefined) clearTimeout(prev)
  persistTimers.set(
    thread,
    setTimeout(
      () => {
        persistTimers.delete(thread)
        saveNow(thread)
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
  foldBlocks.delete(thread)
  void deleteCachedThread(cacheScope(hubOrigin()), thread)
}

function transportReady(): boolean {
  return state.conn === 'open'
}

function hydrateThread(id: string) {
  if (raw.has(id) || hydrating.has(id)) return
  const p = loadCachedThread(cacheScope(hubOrigin()), id)
    .then((cached) => {
      if (!cached || raw.has(id) || !subscribed.has(id)) return
      showHistory(id, cached.events, cached.earlier, false, cached.folds ?? [])
    })
    .finally(() => hydrating.delete(id))
  hydrating.set(id, p)
}

export const eventsOf = (id: string) => raw.get(id) ?? []

export function addPending(thread: string, parts: InputPart[], queued: boolean, client: string, taken = false) {
  const id = ++pendingId
  sentDuring.set(id, connects)
  setState('pending', thread, (l) => [...(l ?? []), { id, parts, queued, client, at: Date.now(), taken }])
  return id
}

export function settlePending(thread: string, id: number, queued: boolean) {
  setState(produce((s) => model.settlePending(s, thread, id, queued, eventsOf(thread))))
  const crossedReconnect = sentDuring.get(id) !== connects
  sentDuring.delete(id)
  if (!crossedReconnect || queued || !subscribed.has(thread) || !transportReady()) return
  subSent.delete(thread)
  void subscribe(thread)
}

export function dropPending(thread: string, id: number) {
  sentDuring.delete(id)
  setState(produce((s) => model.dropPending(s, thread, id)))
}

export function restoreDraft(thread: string, parts: InputPart[][], replace = false) {
  setState(produce((s) => model.restoreDraft(s, thread, parts, replace)))
}

export function takeRestored(thread: string): DraftRestore | null {
  const cur = state.restore[thread]
  if (!cur?.parts.length) return null
  setState('restore', thread, undefined)
  return cur
}

const stopping = new Map<string, Promise<void>>()

export function stopThread(thread: string): Promise<void> {
  const already = stopping.get(thread)
  if (already) return already
  const stop = interrupt(thread).finally(() => stopping.delete(thread))
  stopping.set(thread, stop)
  return stop
}

async function interrupt(thread: string) {
  stopped.set(thread, { after: eventsOf(thread).at(-1)?.seq ?? 0, ended: false })
  const stop = crypto.randomUUID()
  const { unsent } = await call({ op: 'interrupt', thread, turn: model.turnToStop(state, thread), stop })
  putBack(thread, stop, unsent)
}

function putBack(thread: string, stop: string, unsent: Queued[]) {
  if (!hadBack.has(stop)) setState(produce((s) => model.takeBack(s, thread, unsent)))
  hadBack.add(stop)
  if (unsent.length) void call({ op: 'took_back', thread, stop }).catch((e) => console.warn('took back', thread, e))
}

function returnUnread(thread: string, fresh: StoredEvent[]) {
  const stop = stopped.get(thread)
  if (!stop) return
  const v = state.views[thread]
  if (!v) return
  const parts: InputPart[][] = []
  for (const e of fresh) {
    if (e.seq <= stop.after) continue
    if (e.kind === 'turn_completed') stop.ended = true
    if (e.kind === 'turn_started' && stop.ended) {
      stopped.delete(thread)
      break
    }
    if (e.kind !== 'unread') continue
    for (const t of v.turns) {
      if (`${t.id}:input` === e.item) parts.push(t.input)
      for (const x of t.entries)
        if (x.type === 'item' && x.item.id === e.item && x.item.body.type === 'user_message') parts.push(x.item.body.content)
    }
  }
  restoreDraft(thread, parts)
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
  list.push(...fresh)
  raw.delete(thread)
  raw.set(thread, list)
  setState(produce((s) => model.takeEvents(s, thread, fresh)))
  returnUnread(thread, fresh)
  scheduleSave(thread)
  trim()
}

function showHistory(thread: string, events: StoredEvent[], from: number | null, persist = true, blocks: FoldBlock[] = []) {
  raw.delete(thread)
  raw.set(thread, events)
  foldBlocks.set(thread, blocks)
  const hadTurn = events.some((e) => e.kind === 'turn_started' || (e.kind === 'item_completed' && e.item.type === 'user_message'))
  batch(() => {
    setState('views', thread, reconcile(buildView(events, from !== null, blocks), { key: 'id', merge: true }))
    setState('earlier', thread, from)
    setState('loading', thread, false)
    if (hadTurn && state.pending[thread]?.length) setState('pending', thread, (l) => (l ?? []).filter((p) => p.queued))
  })
  trim(thread)
  if (persist) scheduleSave(thread, true)
}

function showEarlier(thread: string, events: StoredEvent[], from: number | null, blocks: FoldBlock[]) {
  const drawn = state.views[thread] ? unwrap(state.views[thread]).turns : []
  const next = buildView(events, from !== null, blocks)
  const older = next.turns.slice(0, next.turns.length - drawn.length)
  const same = next.turns.slice(older.length).every((t, i) => {
    const had = drawn[i]
    return t.id === had.id && (i === drawn.length - 1 || t.entries.length === had.entries.length)
  })
  if (!drawn.length || !older.length || !same) return showHistory(thread, events, from, true, blocks)
  raw.set(thread, events)
  foldBlocks.set(thread, blocks)
  batch(() => {
    setState('views', thread, { partial: next.partial, preface: next.preface, turns: [...older, ...drawn] })
    setState('earlier', thread, from)
  })
  scheduleSave(thread, true)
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
  resetInFlight.delete(id)
  subInFlight.add(id)
  const lastEv = raw.get(id)?.at(-1)
  const after = lastEv?.seq ?? 0
  const afterTs = lastEv?.ts
  const taken = model.takenBy(state, id)
  void call({ op: 'subscribe', thread: id, after_seq: after, tail: TAIL, after_ts: afterTs })
    .then(({ sending, given_back }) => {
      for (const { stop, messages } of given_back ?? []) putBack(id, stop, messages)
      if (subGen.get(id) !== gen) return
      const caught = catching.get(id)
      catching.delete(id)
      const needsResub = resetInFlight.delete(id)
      if (caught) {
        if (caught.length && (!needsResub || (raw.get(id)?.length ?? 0) > 0))
          addEvents(
            id,
            caught.sort((a, b) => a.seq - b.seq),
          )
        else if (!raw.has(id)) showHistory(id, [], null, false)
      }
      const lost = sending ? taken.filter((client) => !sending.includes(client)) : []
      if (lost.length) setState(produce((s) => model.restoreLost(s, id, lost)))
      subInFlight.delete(id)
      setState('loading', id, false)
      if (needsResub && subscribed.has(id) && transportReady()) {
        subSent.delete(id)
        void subscribe(id)
      }
    })
    .catch((e) => {
      if (subGen.get(id) !== gen) return
      console.warn('subscribe', id, e)
      catching.delete(id)
      resetInFlight.delete(id)
      subInFlight.delete(id)
      subSent.delete(id)
      setState('loading', id, false)
    })
}

export const openAgain = (id: string) => void subscribe(id)

export function resubscribe(which: (thread: string, loaded: boolean) => boolean) {
  connects++
  for (const t of subscribed) {
    if (!which(t, !!raw.get(t)?.length)) continue
    subSent.delete(t)
    void subscribe(t)
  }
}

const startsMidway = (thread: string, events: StoredEvent[]) =>
  !subscribed.has(thread) && !raw.get(thread)?.length && (events[0]?.seq ?? 1) > 1

export function receiveFeed(m: Extract<HubToApp, { t: 'events' | 'window' | 'reset' }>) {
  switch (m.t) {
    case 'reset':
      dropThreadCache(m.thread)
      raw.set(m.thread, [])
      foldBlocks.delete(m.thread)
      if (catching.has(m.thread)) catching.set(m.thread, [])
      setState('views', m.thread, emptyView())
      setState('earlier', m.thread, null)
      if (subInFlight.has(m.thread)) {
        resetInFlight.add(m.thread)
      } else {
        subSent.delete(m.thread)
        if (subscribed.has(m.thread) && transportReady()) void subscribe(m.thread)
      }
      return
    case 'events':
      if (startsMidway(m.thread, m.events)) return
      if (catching.has(m.thread)) catching.get(m.thread)!.push(...m.events)
      else addEvents(m.thread, m.events)
      return
    case 'window': {
      const winLast = m.events.at(-1)?.seq ?? 0
      const newer = (raw.get(m.thread) ?? []).filter((e) => e.seq > winLast)
      showHistory(m.thread, newer.length ? [...m.events, ...newer] : [...m.events], m.earlier ? m.from_seq : null, true, m.folds ?? [])
      return
    }
  }
}

function stay(id: string, ms: number) {
  clearTimeout(leaving.get(id))
  leaving.set(
    id,
    setTimeout(() => {
      leaving.delete(id)
      if (!onScreen.has(id)) leave(id)
    }, ms),
  )
}

export function openThread(id: string) {
  onScreen.add(id)
  clearTimeout(leaving.get(id))
  leaving.delete(id)
  follow(id)
}

export function closeThread(id: string) {
  if (!onScreen.delete(id) || !subscribed.has(id)) return
  if (state.threads[id]) stay(id, LINGERS_MS)
  else leave(id)
}

export function warmThread(id: string) {
  if (onScreen.has(id) || !transportReady() || !state.threads[id]) return
  if (subscribed.has(id)) return
  follow(id)
  stay(id, WARM_MS)
}

let early = false
export async function loadRecent(ids: string[]) {
  if (early || (navigator as { connection?: { saveData?: boolean } }).connection?.saveData) return
  early = true
  for (const id of ids.slice(0, EARLY)) {
    if (!transportReady()) return
    if (raw.has(id) || subscribed.has(id)) continue
    warmThread(id)
    await new Promise((r) => setTimeout(r, 150))
  }
}

function follow(id: string) {
  if (subscribed.has(id)) return
  subscribed.add(id)
  const list = raw.get(id)
  if (list) {
    raw.delete(id)
    raw.set(id, list)
  }
  hydrateThread(id)
  if (transportReady()) {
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

function leave(id: string) {
  if (!subscribed.delete(id)) return
  subGen.set(id, (subGen.get(id) ?? 0) + 1)
  catching.delete(id)
  resetInFlight.delete(id)
  subInFlight.delete(id)
  const wasSent = subSent.delete(id)
  if (wasSent && transportReady()) {
    void call({ op: 'unsubscribe', thread: id }).catch((e) => console.warn('unsubscribe', id, e))
  }
  trim()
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
    const kept = foldBlocks.get(id) ?? []
    const keys = new Set(kept.map(foldKey))
    const blocks = [...(r.folds ?? []).filter((f) => !keys.has(foldKey(f))), ...kept]
    showEarlier(id, merged, r.earlier ? r.from_seq : null, blocks)
  })().finally(() => fetching.delete(id))
  fetching.set(id, load)
  return load
}

export const loadingEarlier = (id: string) => fetching.get(id)

function restoredTopEntries(events: StoredEvent[]) {
  const items = new Set<string>()
  let notices = 0
  let prevNotice: { level: string; text: string } | undefined
  for (const e of events) {
    if (e.kind === 'item_started' || e.kind === 'item_completed') {
      if (!e.item.parent) {
        items.add(`${e.turn}:${e.item.id}`)
        prevNotice = undefined
      }
    } else if (e.kind === 'notice') {
      if (!prevNotice || prevNotice.level !== e.level || prevNotice.text !== e.text) {
        notices++
        prevNotice = { level: e.level, text: e.text }
      }
    }
  }
  return items.size + notices
}

function carryLive(prev: ThreadView | undefined, next: ThreadView): ThreadView {
  if (!prev) return next
  const prevByTurn = new Map(prev.turns.map((t) => [t.id, t]))
  for (const t of next.turns) {
    const old = prevByTurn.get(t.id)
    if (!old) continue
    const nextItems = new Map<string, ItemView>()
    for (const e of t.entries) if (e.type === 'item') nextItems.set(e.item.id, e.item)
    for (const e of old.entries) {
      if (e.type !== 'item') continue
      const target = nextItems.get(e.item.id)
      if (target) {
        if (e.item.live !== undefined) target.live = e.item.live
        if (e.item.liveInput !== undefined) target.liveInput = e.item.liveInput
        if (e.item.progress && !target.done) target.progress = e.item.progress
      } else if (e.item.live !== undefined || e.item.liveInput !== undefined) {
        t.entries.push({ type: 'item', item: { ...e.item } })
      }
    }
  }
  return next
}

export function loadFold(thread: string, fold: FoldView | FoldBlock): Promise<void> {
  const key = foldKey(fold)
  const tag = `${thread}:${key}`
  const running = folding.get(tag)
  if (running) return running
  const p = (async () => {
    const events = await call({ op: 'fold_events', thread, ranges: fold.ranges })
    const blocks = foldBlocks.get(thread)
    const loaded = blocks?.find((f) => foldKey(f) === key)
    const list = raw.get(thread)
    if (!blocks || !loaded || !list) return
    const bySeq = new Map<number, StoredEvent>()
    for (const e of list) bySeq.set(e.seq, e)
    for (const e of events) bySeq.set(e.seq, e)
    const merged = [...bySeq.values()].sort((a, b) => a.seq - b.seq)
    const added = restoredTopEntries(events)
    const firstSeq = (f: FoldBlock) => f.ranges[0]?.from_seq ?? 0
    const remaining = blocks
      .filter((f) => foldKey(f) !== key)
      .map((f) =>
        f.turn === loaded.turn && (f.at > loaded.at || (f.at === loaded.at && firstSeq(f) > firstSeq(loaded)))
          ? { ...f, at: f.at + added }
          : f,
      )
    raw.set(thread, merged)
    foldBlocks.set(thread, remaining)
    const partial = (state.earlier[thread] ?? null) !== null
    batch(() => {
      const next = carryLive(state.views[thread], buildView(merged, partial, remaining))
      setState('views', thread, reconcile(next, { key: 'id', merge: true }))
    })
    scheduleSave(thread)
  })().finally(() => folding.delete(tag))
  folding.set(tag, p)
  return p
}

function hasSeq(thread: string, seq: number) {
  const list = raw.get(thread)
  if (!list?.length) return false
  let lo = 0
  let hi = list.length - 1
  while (lo <= hi) {
    const mid = (lo + hi) >> 1
    if (list[mid].seq < seq) lo = mid + 1
    else if (list[mid].seq > seq) hi = mid - 1
    else return true
  }
  return false
}

export async function ensureEvent(thread: string, seq: number): Promise<void> {
  if (!hasSeq(thread, seq) && state.earlier[thread] != null) await loadEarlier(thread, seq).catch(() => {})
}

export function findIn(id: string, query: string) {
  return call({ op: 'find', thread: id, query })
}
