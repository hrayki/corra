import { build } from './build.ts'

export type Answer = { text: string; at: number }
type Row = Answer & { key: string; build: string | null }

const DB_NAME = 'corra-answers'
const ANSWERS = 'answers'
const MEMORY_CHARS = 8_000_000
const DISK_CHARS = 200_000
const DISK_ROWS = 400
const PRUNE_EVERY = 50

const memory = new Map<string, Answer>()
let chars = 0
let writes = 0
let opened: Promise<IDBDatabase | null> | undefined
const warn = (e: unknown) => console.warn('kept answers', e)

const done = <T>(req: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('the browser refused its storage'))
  })

function db(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null)
  opened ??= (async () => {
    const req = indexedDB.open(DB_NAME, 1)
    req.onupgradeneeded = () => req.result.createObjectStore(ANSWERS, { keyPath: 'key' }).createIndex('at', 'at')
    return done(req)
  })().catch((e) => {
    warn(e)
    return null
  })
  return opened
}

async function withRows(mode: IDBTransactionMode, act: (rows: IDBObjectStore) => Promise<void>): Promise<void> {
  const open = await db()
  if (!open) return
  try {
    await act(open.transaction(ANSWERS, mode).objectStore(ANSWERS))
  } catch (e) {
    warn(e)
  }
}

const startingWith = (prefix: string) => IDBKeyRange.bound(prefix, `${prefix}\uffff`)

function forgetInMemory(key: string) {
  chars -= memory.get(key)?.text.length ?? 0
  memory.delete(key)
}

function remember(key: string, answer: Answer) {
  forgetInMemory(key)
  memory.set(key, answer)
  chars += answer.text.length
  for (const oldest of memory.keys()) {
    if (chars <= MEMORY_CHARS || oldest === key) break
    forgetInMemory(oldest)
  }
}

export function atHand(key: string): Answer | undefined {
  const answer = memory.get(key)
  if (answer) remember(key, answer)
  return answer
}

export async function onDisk(key: string): Promise<Answer | undefined> {
  let row: Row | undefined
  await withRows('readonly', async (rows) => {
    row = (await done(rows.get(key))) as Row | undefined
  })
  if (!row || row.build !== build) return undefined
  const answer = { text: row.text, at: row.at }
  if (!memory.has(key)) remember(key, answer)
  return answer
}

export function keepAnswer(key: string, text: string): Answer {
  const answer = { text, at: Date.now() }
  remember(key, answer)
  void withRows('readwrite', async (rows) => {
    if (text.length > DISK_CHARS) {
      await done(rows.delete(key))
      return
    }
    await done(rows.put({ key, build, ...answer } satisfies Row))
    if (writes++ % PRUNE_EVERY) return
    const extra = (await done(rows.count())) - DISK_ROWS
    if (extra <= 0) return
    for (const oldest of await done(rows.index('at').getAllKeys(null, extra))) rows.delete(oldest)
  })
  return answer
}

export function forgetAnswers(prefix: string, except: (key: string) => boolean = () => false): Promise<void> {
  for (const key of memory.keys()) if (key.startsWith(prefix) && !except(key)) forgetInMemory(key)
  return withRows('readwrite', async (rows) => {
    for (const key of await done(rows.getAllKeys(startingWith(prefix)))) if (!except(String(key))) rows.delete(key)
  })
}
