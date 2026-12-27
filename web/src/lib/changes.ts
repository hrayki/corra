import { createStore, reconcile } from 'solid-js/store'
import { call } from './transport'
import { errorText } from './action'
import { keep, recall } from './kept'
import type { BranchPr } from '../proto/BranchPr'
import type { RepoChanges } from '../proto/RepoChanges'

export type Changes = { repos: RepoChanges[]; at: number; error?: string }

const [changes, setChanges] = createStore<Record<string, Changes | undefined>>({})
const [prs, setPrs] = createStore<Record<string, BranchPr | null | undefined>>({})
const inFlight = new Set<string>()
const prInFlight = new Map<string, string>()

export function changesOf(thread: string): Changes | undefined {
  return changes[thread]
}

export function primaryBranch(thread: string): { repo?: string; branch: string } | undefined {
  const repos = changes[thread]?.repos ?? []
  for (const r of repos) {
    if (r.branch) return { repo: repoName(r), branch: r.branch }
  }
  return undefined
}

export function prOf(thread: string): BranchPr | null | undefined {
  return prs[thread]
}

export function totals(thread: string) {
  let files = 0
  let added = 0
  let removed = 0
  for (const r of changesOf(thread)?.repos ?? [])
    for (const f of r.files) {
      files++
      added += f.added
      removed += f.removed
    }
  return { files, added, removed }
}

export async function recallChanges(thread: string) {
  if (changes[thread]) return
  const last = await recall<RepoChanges[]>('changes', { thread })
  if (!last || changes[thread]) return
  setChanges(thread, { repos: last.value, at: last.at })
  const first = last.value.find((r) => r.branch)
  if (!first?.branch) return
  const pr = await recall<BranchPr | null>('pr', prKey(thread, repoName(first), first.branch))
  if (pr && prs[thread] === undefined) setPrs(thread, pr.value)
}

const repoName = (r: RepoChanges) => (r.repo === '.' ? undefined : r.repo)
const prKey = (thread: string, repo: string | undefined, branch: string) => ({ thread, repo, branch })

export async function refreshChanges(thread: string) {
  if (inFlight.has(thread)) return
  inFlight.add(thread)
  try {
    const repos = await call({ op: 'changes', thread })
    keep('changes', { thread }, repos)
    const v: Changes = { repos, at: Date.now() }
    setChanges(thread, reconcile(v, { key: 'path', merge: true }))
    const b = repos.find((r) => r.branch)
    if (b?.branch) {
      void refreshPr(thread, repoName(b), b.branch)
    } else {
      prInFlight.delete(thread)
      setPrs(thread, null)
    }
  } catch (e) {
    const prev = changesOf(thread)
    setChanges(thread, { repos: prev?.repos ?? [], at: prev?.at ?? 0, error: errorText(e) })
  } finally {
    inFlight.delete(thread)
  }
}

export async function refreshPr(thread: string, repo: string | undefined, branch: string) {
  if (!branch || branch === 'HEAD' || branch === 'main' || branch === 'master') {
    prInFlight.delete(thread)
    setPrs(thread, null)
    return
  }
  const key = `${repo ?? ''}:${branch}`
  if (prInFlight.get(thread) === key) return
  prInFlight.set(thread, key)
  try {
    const r = await call({ op: 'thread_pr', thread, ...(repo ? { repo } : {}), branch })
    keep('pr', prKey(thread, repo, branch), r)
    if (prInFlight.get(thread) === key) setPrs(thread, r ?? null)
  } catch {
    const last = await recall<BranchPr | null>('pr', prKey(thread, repo, branch))
    if (prInFlight.get(thread) === key) setPrs(thread, last?.value ?? null)
  } finally {
    if (prInFlight.get(thread) === key) prInFlight.delete(thread)
  }
}
