import { batch } from 'solid-js'
import { produce, reconcile } from 'solid-js/store'
import type { HubToApp } from '../proto/HubToApp'
import type { InputPart } from '../proto/InputPart'
import type { ItemBody } from '../proto/ItemBody'
import type { StoredEvent } from '../proto/StoredEvent'
import * as model from './model'
import type { DraftRestore } from './model'
import { setState, state } from './state'
import { buildView, emptyView, patchItemDetail } from './timeline'
import { call } from './transport'

const TAIL = 4
const STOP_RETURNS = 60_000

const raw = new Map<string, StoredEvent[]>()
const subscribed = new Set<string>()
const catching = new Map<string, StoredEvent[]>()
const stoppedAt = new Map<string, number>()
let pendingId = 0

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
  const last = list.length ? list[list.length - 1].seq : 0
  const fresh = events.filter((e) => e.seq > last)
  if (!fresh.length) return
  const seen = model.userMessages(list)
  list.push(...fresh)
  raw.set(thread, list)
  setState(produce((s) => model.takeEvents(s, thread, seen, fresh)))
  returnUnread(thread, fresh)
}

function showHistory(thread: string, events: StoredEvent[], from: number | null) {
  raw.set(thread, events)
  const hadTurn = events.some((e) => e.kind === 'turn_started' || (e.kind === 'item_completed' && e.item.type === 'user_message'))
  batch(() => {
    setState('views', thread, reconcile(buildView(events, from !== null), { key: 'id', merge: true }))
    setState('earlier', thread, from)
    setState('loading', thread, false)
    if (hadTurn && state.pending[thread]?.length) setState('pending', thread, (l) => (l ?? []).filter((p) => p.queued))
  })
}

function subscribe(id: string) {
  if (!raw.has(id)) {
    catching.set(id, [])
    setState('loading', id, true)
  }
  void call({ op: 'subscribe', thread: id, after_seq: raw.get(id)?.at(-1)?.seq ?? 0, tail: TAIL })
    .then(() => {
      const caught = catching.get(id)
      catching.delete(id)
      if (!caught) return
      if (caught.length)
        addEvents(
          id,
          caught.sort((a, b) => a.seq - b.seq),
        )
      else if (!raw.has(id)) showHistory(id, [], null)
    })
    .catch(() => catching.delete(id))
    .finally(() => setState('loading', id, false))
}

export function resubscribe(which: (thread: string, loaded: boolean) => boolean) {
  for (const t of subscribed) if (which(t, !!raw.get(t)?.length)) subscribe(t)
}

export function receiveFeed(m: Extract<HubToApp, { t: 'events' | 'window' | 'reset' }>) {
  switch (m.t) {
    case 'reset':
      raw.set(m.thread, [])
      setState('views', m.thread, emptyView())
      setState('earlier', m.thread, null)
      if (subscribed.has(m.thread)) subscribe(m.thread)
      return
    case 'events':
      if (catching.has(m.thread)) catching.get(m.thread)!.push(...m.events)
      else addEvents(m.thread, m.events)
      return
    case 'window':
      showHistory(m.thread, [...m.events], m.earlier ? m.from_seq : null)
      return
  }
}

export function openThread(id: string) {
  if (subscribed.has(id)) return
  subscribed.add(id)
  subscribe(id)
}

export function closeThread(id: string) {
  if (!subscribed.delete(id)) return
  void call({ op: 'unsubscribe', thread: id }).catch((e) => console.warn(`couldn't unsubscribe from ${id}`, e))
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
