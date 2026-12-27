const RATE = 16_000
const FRAME = 320
const REACH = 16
const FINE = 64

class Mic extends AudioWorkletProcessor {
  constructor() {
    super()
    this.step = sampleRate / RATE
    const slow = Math.max(1, this.step)
    this.wide = Math.ceil(REACH * slow)
    this.kernel = new Float32Array((this.wide + 1) * FINE + 1)
    const cut = 0.92 / slow
    for (let i = 0; i < this.kernel.length; i++) {
      const x = i / FINE
      const inside = x < this.wide ? 0.5 + 0.5 * Math.cos((Math.PI * x) / this.wide) : 0
      this.kernel[i] = inside * (x === 0 ? cut : Math.sin(Math.PI * x * cut) / (Math.PI * x))
    }
    this.held = new Float32Array(this.wide)
    this.at = this.wide
    this.frame = new Int16Array(FRAME)
    this.filled = 0
    this.power = 0
  }

  put(sample) {
    const v = Math.max(-1, Math.min(1, sample))
    this.power += v * v
    this.frame[this.filled++] = Math.round(v * 32767)
    if (this.filled < FRAME) return
    this.port.postMessage({ pcm: this.frame, loud: Math.sqrt(this.power / FRAME) }, [this.frame.buffer])
    this.frame = new Int16Array(FRAME)
    this.filled = 0
    this.power = 0
  }

  process(inputs) {
    const channels = inputs[0]
    const n = channels[0]?.length ?? 0
    if (!n) return true
    const next = new Float32Array(this.held.length + n)
    next.set(this.held)
    for (const c of channels) for (let i = 0; i < n; i++) next[this.held.length + i] += c[i] / channels.length
    for (; Math.ceil(this.at) + this.wide < next.length; this.at += this.step) {
      const from = Math.ceil(this.at - this.wide)
      const to = Math.floor(this.at + this.wide)
      let sum = 0
      for (let i = Math.max(0, from); i <= to; i++) sum += next[i] * this.kernel[Math.round(Math.abs(i - this.at) * FINE)]
      this.put(sum)
    }
    const done = Math.max(0, Math.floor(this.at) - this.wide - 1)
    this.held = next.slice(done)
    this.at -= done
    return true
  }
}

registerProcessor('corra-mic', Mic)
