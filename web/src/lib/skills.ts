import type { SkillFile } from '../proto/SkillFile'

export type SkillUpload = { name: string; files: SkillFile[] }

export type PickedFile = { path: string; bytes: Uint8Array }

export const MAX_BYTES = 5 * 1024 * 1024

export const MAX_TOTAL_BYTES = 50 * 1024 * 1024
const SKIPPED = new Set(['node_modules', '__pycache__'])

function encode(bytes: Uint8Array): string {
  let text = ''
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return btoa(text)
}

function frontmatterName(skill: Uint8Array): string | undefined {
  const text = new TextDecoder().decode(skill)
  const head = /^---\r?\n([\s\S]*?)\r?\n---/.exec(text)?.[1]
  return head ? /^name:\s*["']?([^"'\r\n]+?)["']?\s*$/m.exec(head)?.[1]?.trim() : undefined
}

export function groupSkills(picked: PickedFile[]): SkillUpload[] {
  const byName = new Map<string, PickedFile[]>()
  const loose: PickedFile[] = []
  for (const f of picked) {
    const parts = f.path.split('/').filter(Boolean)
    if (parts.some((p) => p.startsWith('.') || SKIPPED.has(p))) continue
    if (parts.length < 2) {
      loose.push({ path: parts.join('/'), bytes: f.bytes })
      continue
    }
    const [top, ...rest] = parts
    byName.set(top, [...(byName.get(top) ?? []), { path: rest.join('/'), bytes: f.bytes }])
  }
  if (loose.length) {
    const top = loose.find((f) => f.path === 'SKILL.md')
    const name = top && frontmatterName(top.bytes)
    if (!name) throw new Error('Pick the folder that holds the skill, so its name comes along.')
    byName.set(name, loose)
  }
  const nested = [...byName.entries()].flatMap(([name, files]) =>
    files.some((f) => f.path === 'SKILL.md') ? [[name, files] as const] : splitFolder(files),
  )
  if (!nested.length) throw new Error('No SKILL.md in that folder.')
  return nested.map(([name, files]) => {
    const total = files.reduce((n, f) => n + f.bytes.length, 0)
    if (total > MAX_BYTES) throw new Error(`${name} is over 5 MB.`)
    return {
      name,
      files: files.map((f) => ({
        path: f.path,
        data: encode(f.bytes),
        executable: f.bytes[0] === 0x23 && f.bytes[1] === 0x21,
      })),
    }
  })
}

function splitFolder(files: PickedFile[]): (readonly [string, PickedFile[]])[] {
  const inner = new Map<string, PickedFile[]>()
  for (const f of files) {
    const [top, ...rest] = f.path.split('/')
    if (!rest.length) continue
    inner.set(top, [...(inner.get(top) ?? []), { path: rest.join('/'), bytes: f.bytes }])
  }
  return [...inner.entries()].filter(([, fs]) => fs.some((f) => f.path === 'SKILL.md'))
}

export async function readSkills(files: File[]): Promise<SkillUpload[]> {
  const picked = await Promise.all(
    files.map(async (f) => ({ path: f.webkitRelativePath || f.name, bytes: new Uint8Array(await f.arrayBuffer()) })),
  )
  return groupSkills(picked)
}
