import type { SkillFile } from '../proto/SkillFile'

export type SkillUpload = { name: string; files: SkillFile[] }

export type PickedFile = { path: string; bytes: Uint8Array }

export type SkillFileInput = { path: string; executable: boolean; data: string }

export type SkillFileView = SkillFileInput & { size: number; text: string | null }

export const MAX_BYTES = 5 * 1024 * 1024

export const MAX_TOTAL_BYTES = 50 * 1024 * 1024
const SKIPPED = new Set(['node_modules', '__pycache__'])
const utf8 = new TextDecoder('utf-8', { fatal: true })

export function encodeBytes(bytes: Uint8Array): string {
  let text = ''
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return btoa(text)
}

export function decodeBytes(data: string): Uint8Array {
  const raw = atob(data)
  const bytes = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i)
  return bytes
}

export function textOf(bytes: Uint8Array): string | null {
  if (bytes.includes(0)) return null
  for (const b of bytes) if (b < 0x20 && b !== 9 && b !== 10 && b !== 13) return null
  try {
    return utf8.decode(bytes)
  } catch {
    return null
  }
}

export function viewFile(file: SkillFileInput): SkillFileView {
  const bytes = decodeBytes(file.data)
  return { path: file.path, executable: file.executable, data: file.data, size: bytes.length, text: textOf(bytes) }
}

export function sortFiles(files: SkillFileView[]): SkillFileView[] {
  return [...files].sort((a, b) =>
    a.path === 'SKILL.md' ? (b.path === 'SKILL.md' ? 0 : -1) : b.path === 'SKILL.md' ? 1 : a.path.localeCompare(b.path),
  )
}

export function viewFiles(files: SkillFileInput[]): SkillFileView[] {
  return sortFiles(files.map(viewFile))
}

export function textFile(path: string, text: string, executable = false): SkillFileView {
  const bytes = new TextEncoder().encode(text)
  return { path, executable, data: encodeBytes(bytes), size: bytes.length, text }
}

export function editText(file: SkillFileView, text: string): SkillFileView {
  return textFile(file.path, text, file.executable)
}

export function toSkillFile(file: SkillFileView): SkillFile {
  return { path: file.path, data: file.data, executable: file.executable }
}

export function filesBytes(files: { data: string }[]): number {
  return files.reduce((n, f) => n + decodeBytes(f.data).length, 0)
}

export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`
  const mb = bytes / (1024 * 1024)
  return `${Number.isInteger(mb) ? mb : mb.toFixed(1)} MB`
}

export function checkSkillSize(name: string, bytes: number): void {
  if (bytes > MAX_BYTES) throw new Error(`${name} is over ${sizeText(MAX_BYTES)}.`)
}

export function checkTotalSize(bytes: number): void {
  if (bytes > MAX_TOTAL_BYTES) throw new Error(`Skills can hold at most ${sizeText(MAX_TOTAL_BYTES)} together. Remove something first.`)
}

export function filePath(path: string, files: SkillFileView[], except?: string): string {
  const clean = path.trim().replace(/^(?:\.\/)+/, '')
  const parts = clean.split('/')
  if (!clean || parts.some((p) => !p || p === '.' || p === '..' || p.includes('\\') || p.includes('\0')))
    throw new Error('Use a path inside the skill, like notes.md or scripts/check.sh.')
  const clash = files.some(
    (f) => f.path !== except && (f.path === clean || f.path.startsWith(`${clean}/`) || clean.startsWith(`${f.path}/`)),
  )
  if (clash) throw new Error(`A file at ${clean} is already in this skill.`)
  return clean
}

function frontmatterName(skill: Uint8Array): string | undefined {
  const text = new TextDecoder().decode(skill)
  const head = /^---\r?\n([\s\S]*?)\r?\n---/.exec(text)?.[1]
  return head ? /^name:\s*["']?([^"'\r\n]+?)["']?\s*$/m.exec(head)?.[1]?.trim() : undefined
}

const taken = (path: string) =>
  path
    .split('/')
    .filter(Boolean)
    .every((p) => !p.startsWith('.') && !SKIPPED.has(p))

export function groupSkills(picked: PickedFile[]): SkillUpload[] {
  const byName = new Map<string, PickedFile[]>()
  const loose: PickedFile[] = []
  for (const f of picked) {
    const parts = f.path.split('/').filter(Boolean)
    if (!taken(f.path)) continue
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
    checkSkillSize(name, total)
    return {
      name,
      files: files.map((f) => ({
        path: f.path,
        data: encodeBytes(f.bytes),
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
  const pathOf = (f: File) => f.webkitRelativePath || f.name
  const picked = await Promise.all(
    files.filter((f) => taken(pathOf(f))).map(async (f) => ({ path: pathOf(f), bytes: new Uint8Array(await f.arrayBuffer()) })),
  )
  return groupSkills(picked)
}
