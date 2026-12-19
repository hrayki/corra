import type { AgentKind } from '../proto/AgentKind'
import type { AgentUsage } from '../proto/AgentUsage'
import type { HubToApp } from '../proto/HubToApp'
import type { SetupLog } from '../proto/SetupLog'
import type { StoredEvent } from '../proto/StoredEvent'
import type { FoldBlock } from '../proto/FoldBlock'

const DB_NAME = 'corra-cache'
const DB_VERSION = 1
const CACHE_SCHEMA = 1
const SNAPSHOTS = 'snapshots'
const THREADS = 'threads'
const MAX_THREADS = 30
const MAX_THREAD_EVENTS = 2000

export type SnapshotMessage = Extract<HubToApp, { t: 'snapshot' }>

export type CachedSnapshot = {
  v: number
  savedAt: number
  snapshot: SnapshotMessage
  sent: Record<string, number>
  usage: Partial<Record<AgentKind, AgentUsage>>
  projectStatus: Record<string, { stage?: string; setup?: SetupLog }>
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

export function cacheScope(origin: string): string {
  if (origin) return origin
  return typeof location !== 'undefined' ? location.origin : 'local'
}

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null)
  if (dbPromise) return dbPromise
  dbPromise = new Promise((resolve) => {
    try {
      const req = indexedDB.open(DB_NAME, DB_VERSION)
      req.onupgradeneeded = () => {
        const db = req.result
        if (!db.objectStoreNames.contains(SNAPSHOTS)) db.createObjectStore(SNAPSHOTS)
        if (!db.objectStoreNames.contains(THREADS)) {
          const store = db.createObjectStore(THREADS, { keyPath: 'key' })
          store.createIndex('scope', 'scope')
        }
      }
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => {
        console.warn("couldn't open the local cache", req.error)
        resolve(null)
      }
    } catch (e) {
      console.warn("couldn't open the local cache", e)
      resolve(null)
    }
  })
  return dbPromise
}

function txDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve()
    tx.onerror = () => reject(tx.error ?? new Error('cache write failed'))
    tx.onabort = () => reject(tx.error ?? new Error('cache write aborted'))
  })
}

function reqValue<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('cache read failed'))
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
    console.warn("couldn't read the cached thread list", e)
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
    console.warn("couldn't save the cached thread list", e)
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
    console.warn(`couldn't read cached thread ${thread}`, e)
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
    const tx = db.transaction(THREADS, 'readwrite')
    const store = tx.objectStore(THREADS)
    store.put(entry)
    const all = (await reqValue(store.index('scope').getAll(scope))) as CachedThread[]
    if (all.length > MAX_THREADS) {
      all.sort((a, b) => a.savedAt - b.savedAt)
      for (const old of all.slice(0, all.length - MAX_THREADS)) store.delete(old.key)
    }
    await txDone(tx)
  } catch (e) {
    console.warn(`couldn't save cached thread ${thread}`, e)
  }
}

export async function deleteCachedThread(scope: string, thread: string): Promise<void> {
  const db = await openDb()
  if (!db) return
  try {
    const tx = db.transaction(THREADS, 'readwrite')
    tx.objectStore(THREADS).delete(`${scope}:${thread}`)
    await txDone(tx)
  } catch (e) {
    console.warn(`couldn't delete cached thread ${thread}`, e)
  }
}

export async function pruneCachedThreads(scope: string, keep: Set<string>): Promise<void> {
  const db = await openDb()
  if (!db) return
  try {
    const tx = db.transaction(THREADS, 'readwrite')
    const store = tx.objectStore(THREADS)
    const all = (await reqValue(store.index('scope').getAll(scope))) as CachedThread[]
    for (const entry of all) {
      if (!keep.has(entry.thread)) store.delete(entry.key)
    }
    await txDone(tx)
  } catch (e) {
    console.warn("couldn't prune deleted cached threads", e)
  }
}

export async function clearCache(scope: string): Promise<void> {
  const db = await openDb()
  if (!db) return
  try {
    const tx = db.transaction([SNAPSHOTS, THREADS], 'readwrite')
    tx.objectStore(SNAPSHOTS).delete(scope)
    const threads = tx.objectStore(THREADS)
    const keys = (await reqValue(threads.index('scope').getAllKeys(scope))) as IDBValidKey[]
    for (const k of keys) threads.delete(k)
    await txDone(tx)
  } catch (e) {
    console.warn("couldn't clear the local cache", e)
  }
}
