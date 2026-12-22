const letters = (s: string) => Array.from(s).filter((c) => /[\p{L}\p{N}]/u.test(c))

const pair = (a: string, b = '') => a.toUpperCase() + b.toLowerCase()

export function monograms(names: string[]): Map<string, string> {
  const out = new Map<string, string>()
  const taken = new Set<string>()
  const byLength = [...new Set(names)].sort((a, b) => a.length - b.length || a.localeCompare(b))
  for (const name of byLength) {
    const all = letters(name)
    const first = all[0] ?? '#'
    const [, second] = name
      .split(/[^\p{L}\p{N}]+/u)
      .filter(Boolean)
      .map((word) => letters(word)[0])
    const tries = [second, ...all.slice(1), ...Array.from({ length: names.length }, (_, i) => String(i + 1))].filter((c) => c !== undefined)
    const mark = all.length === 1 && !taken.has(pair(first)) ? pair(first) : tries.map((c) => pair(first, c)).find((m) => !taken.has(m))!
    taken.add(mark)
    out.set(name, mark)
  }
  return out
}
