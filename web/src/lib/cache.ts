import { forgetAnswers } from './answers.ts'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentUsage } from '../proto/AgentUsage'
import type { HubToApp } from '../proto/HubToApp'
import type { SetupLog } from '../proto/SetupLog'
import type { StoredEvent } from '../proto/StoredEvent'
import type { FoldBlock } from '../proto/FoldBlock'

const DB_NAME = 'corra-cache'
const DB_VERSION = 2
const CACHE_SCHEMA = 4
const SNAPSHOTS = 'snapshots'
const THREADS = 'threads'
const META = 'meta'
const MAX_THREAD_EVENTS = 2000

export type SnapshotMessage = Extract<HubToApp, { t: 'snapshot' }>

export type CachedSnapshot = {
  v: number
  savedAt: number
  snapshot: SnapshotMessage
  sent: Record<string, number>
  usage: Partial<Record<AgentKind, AgentUsage>>
  projectStatus: Record<string, { stage?: string; setups?: SetupLog[] }>
}

export type CachedThread = {
  v: number
  key: string
  scope: string
  thread: string
  savedAt: number
  events: StoredEvent[]
  earlier: number | null
  lastSeq: number
  folds?: FoldBlock[]
}

let dbPromise: Promise<IDBDatabase | null> | null = null
const orders = new Map<string, Set<string>>()
const warn = (e: unknown) => console.warn('local cache', e)

export function cacheScope(origin: string): string {
  if (origin) return origin
  return typeof location !== 'undefined' ? location.origin : 'local'
}

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null)
  if (dbPromise) return dbPromise
  dbPromise = new Promise((resolve) => {
    const fail = (e: unknown) => {
      warn(e)
      resolve(null)
    }
    try {
      const req = indexedDB.open(DB_NAME, DB_VERSION)
      req.onupgradeneeded = () => {
        const db = req.result
        const tx = req.transaction!
        if (!db.objectStoreNames.contains(SNAPSHOTS)) db.createObjectStore(SNAPSHOTS)
        const had = db.objectStoreNames.contains(THREADS)
        if (!had) {
          const store = db.createObjectStore(THREADS, { keyPath: 'key' })
          store.createIndex('scope', 'scope')
        }
        if (!db.objectStoreNames.contains(META)) {
          const meta = db.createObjectStore(META, { keyPath: 'k' })
          meta.createIndex('s', 's')
          if (had) {
            const all = tx.objectStore(THREADS).getAll()
            all.onsuccess = () => {
              for (const e of all.result as CachedThread[]) meta.put({ k: e.key, s: e.scope, a: e.savedAt })
            }
          }
        }
      }
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => fail(req.error)
    } catch (e) {
      fail(e)
    }
  })
  return dbPromise
}

function txDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve()
    tx.onerror = tx.onabort = () => reject(tx.error ?? new Error('cache'))
  })
}

function reqValue<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('cache'))
  })
}

export async function loadCachedSnapshot(scope: string): Promise<CachedSnapshot | null> {
  const db = await openDb()
  if (!db) return null
  try {
    const tx = db.transaction(SNAPSHOTS, 'readonly')
    const raw = (await reqValue(tx.objectStore(SNAPSHOTS).get(scope))) as CachedSnapshot | undefined
    if (!raw || raw.v !== CACHE_SCHEMA || !raw.snapshot || raw.snapshot.t !== 'snapshot') return null
    return raw
  } catch (e) {
    warn(e)
    return null
  }
}

export async function saveCachedSnapshot(scope: string, data: Omit<CachedSnapshot, 'v' | 'savedAt'>): Promise<void> {
  const db = await openDb()
  if (!db) return
  try {
    const entry: CachedSnapshot = { v: CACHE_SCHEMA, savedAt: Date.now(), ...data }
    const tx = db.transaction(SNAPSHOTS, 'readwrite')
    tx.objectStore(SNAPSHOTS).put(entry, scope)
    await txDone(tx)
  } catch (e) {
    warn(e)
  }
}

export async function loadCachedThread(scope: string, thread: string): Promise<CachedThread | null> {
  const db = await openDb()
  if (!db) return null
  try {
    const tx = db.transaction(THREADS, 'readonly')
    const raw = (await reqValue(tx.objectStore(THREADS).get(`${scope}:${thread}`))) as CachedThread | undefined
    if (!raw || raw.v !== CACHE_SCHEMA || !Array.isArray(raw.events)) return null
    return raw
  } catch (e) {
    warn(e)
    return null
  }
}

export async function saveCachedThread(
  scope: string,
  thread: string,
  events: StoredEvent[],
  earlier: number | null,
  folds: FoldBlock[] = [],
): Promise<void> {
  const db = await openDb()
  if (!db) return
  let start = events.length > MAX_THREAD_EVENTS ? events.length - MAX_THREAD_EVENTS : 0
  while (start > 0 && events[start].kind !== 'turn_started') start--
  let kept = start > 0 ? events.slice(start) : events
  const firstSeq = kept[0]?.seq ?? 0
  if (start > 0) {
    const session = events.slice(0, start).findLast((e) => e.kind === 'session')
    if (session) kept = [session, ...kept]
  }
  const lastSeq = kept.length ? kept[kept.length - 1].seq : 0
  const adjustedEarlier = start > 0 && kept.length ? firstSeq : earlier
  const keptFolds = folds.filter((f) => f.ranges.length === 0 || f.ranges[f.ranges.length - 1].to_seq >= firstSeq)
  try {
    const entry: CachedThread = {
      v: CACHE_SCHEMA,
      key: `${scope}:${thread}`,
      scope,
      thread,
      savedAt: Date.now(),
      events: kept,
      earlier: adjustedEarlier,
      lastSeq,
      folds: keptFolds,
    }
    const tx = db.transaction([THREADS, META], 'readwrite')
    const threads = tx.objectStore(THREADS)
    const meta = tx.objectStore(META)
    threads.put(entry)
    meta.put({ k: entry.key, s: scope, a: entry.savedAt })
    let order = orders.get(scope)
    if (!order) {
      const rows = (await reqValue(meta.index('s').getAll(scope))) as Array<{ k: string; a: number }>
      rows.sort((a, b) => a.a - b.a)
      order = new Set(rows.map((r) => r.k))
      orders.set(scope, order)
    }
    order.delete(entry.key)
    order.add(entry.key)
    for (const key of order) {
      if (order.size <= 30) break
      order.delete(key)
      threads.delete(key)
      meta.delete(key)
    }
    await txDone(tx)
  } catch (e) {
    orders.delete(scope)
    warn(e)
  }
}

export async function deleteCachedThread(scope: string, thread: string): Promise<void> {
  void forgetAnswers(`${scope}|${thread}|`)
  const db = await openDb()
  if (!db) return
  try {
    const tx = db.transaction([THREADS, META], 'readwrite')
    tx.objectStore(THREADS).delete(`${scope}:${thread}`)
    tx.objectStore(META).delete(`${scope}:${thread}`)
    await txDone(tx)
    orders.delete(scope)
  } catch (e) {
    warn(e)
  }
}

export async function pruneCachedThreads(scope: string, keep: Set<string>): Promise<void> {
  void forgetAnswers(`${scope}|`, (key) => {
    const thread = key.slice(scope.length + 1).split('|', 1)[0]
    return !thread || keep.has(thread)
  })
  const db = await openDb()
  if (!db) return
  try {
    const tx = db.transaction([THREADS, META], 'readwrite')
    const threads = tx.objectStore(THREADS)
    const meta = tx.objectStore(META)
    const keys = (await reqValue(meta.index('s').getAllKeys(scope))) as string[]
    for (const key of keys) {
      if (keep.has(key.slice(scope.length + 1))) continue
      threads.delete(key)
      meta.delete(key)
    }
    await txDone(tx)
    orders.delete(scope)
  } catch (e) {
    warn(e)
  }
}

export async function clearCache(scope: string): Promise<void> {
  await forgetAnswers(`${scope}|`)
  const db = await openDb()
  if (!db) return
  try {
    const tx = db.transaction([SNAPSHOTS, THREADS, META], 'readwrite')
    tx.objectStore(SNAPSHOTS).delete(scope)
    const threads = tx.objectStore(THREADS)
    const meta = tx.objectStore(META)
    const keys = (await reqValue(meta.index('s').getAllKeys(scope))) as string[]
    for (const key of keys) {
      threads.delete(key)
      meta.delete(key)
    }
    await txDone(tx)
    orders.delete(scope)
  } catch (e) {
    warn(e)
  }
}
