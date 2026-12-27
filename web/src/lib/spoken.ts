import type { Dictated } from '../proto/Dictated'

export const RATE = 16_000
export const PIECE = 0.3 * RATE
const LONGEST = 3 * RATE

const UNSPACED = /[\u3000-\u9fff\uff00-\uffef]/

export function joined(a: string, b: string): string {
  if (!a || !b || /\s$/.test(a) || /^\s/.test(b)) return a + b
  return UNSPACED.test(a.at(-1)!) || UNSPACED.test(b[0]) ? a + b : `${a} ${b}`
}

export const continued = (before: string, said: string) =>
  /[\p{L}\p{N},;:(][^\S\n]*$/u.test(before) && /^\p{Lu}\p{Ll}+(?=[\s,.?!]|$)/u.test(said) ? said[0].toLowerCase() + said.slice(1) : said

export type Piece = { from: number; pcm: Int16Array; last: boolean }

export class Spoken {
  private frames: Int16Array[] = []
  private kept = 0
  private end = 0
  private sent = 0
  private start = 0
  private earlier = ''
  private settled = ''
  private rest = ''
  private over = false
  private lastSent = false

  hear(pcm: Int16Array) {
    if (this.over) return
    this.frames.push(pcm)
    this.end += pcm.length
  }

  finish() {
    this.over = true
  }

  get seconds() {
    return this.end / RATE
  }

  text(): string {
    return joined(this.earlier, this.settled + this.rest)
  }

  next(): Piece | null {
    const waiting = this.end - this.sent
    if (this.lastSent || (waiting < PIECE && !this.over)) return null
    const pcm = this.sound(this.sent, Math.min(this.end, this.sent + LONGEST))
    const piece = { from: this.sent, pcm, last: false }
    this.sent += pcm.length
    piece.last = this.lastSent = this.over && this.sent === this.end
    return piece
  }

  again() {
    this.sent = this.kept
    this.lastSent = false
  }

  take(d: Dictated) {
    if (d.start < this.start || d.start > this.kept) return
    if (d.start !== this.start) {
      this.earlier = joined(this.earlier, this.settled)
      this.start = d.start
    }
    this.settled = d.settled
    this.rest = d.rest
    this.forget(d.settled_to)
  }

  private sound(from: number, to: number): Int16Array {
    const out = new Int16Array(to - from)
    let at = this.kept
    for (const f of this.frames) {
      if (at + f.length > from && at < to) {
        const skip = Math.max(0, from - at)
        out.set(f.subarray(skip, Math.min(f.length, to - at)), at + skip - from)
      }
      at += f.length
    }
    return out
  }

  private forget(to: number) {
    while (this.frames.length && this.kept + this.frames[0].length <= to) this.kept += this.frames.shift()!.length
    if (this.frames.length && this.kept < to) {
      this.frames[0] = this.frames[0].subarray(to - this.kept)
      this.kept = to
    }
    this.sent = Math.max(this.sent, this.kept)
  }
}

export function base64(pcm: Int16Array): string {
  const bytes = new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength)
  let text = ''
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return btoa(text)
}
