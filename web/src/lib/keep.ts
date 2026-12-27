export class Keep<T> {
  private readonly kept = new Map<string, { value: T; size: number }>()
  private readonly room: number
  private used = 0

  constructor(room: number) {
    this.room = room
  }

  get(key: string): T | undefined {
    const had = this.kept.get(key)
    if (!had) return undefined
    this.kept.delete(key)
    this.kept.set(key, had)
    return had.value
  }

  set(key: string, value: T, size: number) {
    if (size > this.room / 4) return
    this.used += size - (this.kept.get(key)?.size ?? 0)
    this.kept.delete(key)
    this.kept.set(key, { value, size })
    for (const [oldest, { size }] of this.kept) {
      if (this.used <= this.room) break
      this.kept.delete(oldest)
      this.used -= size
    }
  }
}
