function stage() {
  const BUSY_FPS = 60
  const IDLE_FPS = 15
  const SLOW_MS = 26
  let make
  let shown = {}
  let canvas
  let size = { width: 1, height: 1, ratio: 1 }
  let still = false
  let focused = true
  let scale = 1
  let last = 0
  let slow = 0
  let drawing = false
  const next = self.requestAnimationFrame ? (f) => self.requestAnimationFrame(f) : (f) => setTimeout(() => f(performance.now()), 16)

  const fit = () => {
    const ratio = Math.min(size.ratio, 2) * scale
    canvas.width = Math.max(1, Math.round(size.width * ratio))
    canvas.height = Math.max(1, Math.round(size.height * ratio))
    shown.resize?.({ width: size.width, height: size.height, ratio })
  }

  const draw = (now) => {
    drawing = false
    const since = now - last
    const due = 1000 / (focused ? BUSY_FPS : IDLE_FPS) - 3
    if (last && since < due) return loop()
    last = now
    shown.frame?.(now / 1000, Math.min(since, 100) / 1000)
    if (still) return
    slow = focused && since > SLOW_MS && since < 500 ? slow + 1 : Math.max(0, slow - 1)
    if (slow > 40 && scale > 0.4) {
      slow = 0
      scale *= 0.75
      fit()
    }
    loop()
  }

  const loop = () => {
    if (drawing) return
    drawing = true
    next(draw)
  }

  const heard = {
    start(m) {
      canvas = m.canvas
      still = m.still
      size = m.size
      const ratio = Math.min(size.ratio, 2)
      canvas.width = Math.max(1, Math.round(size.width * ratio))
      canvas.height = Math.max(1, Math.round(size.height * ratio))
      if (!make) throw new Error('the scene never called scene()')
      shown = make({ canvas, width: size.width, height: size.height, ratio, mode: m.mode, layer: m.layer, files: m.files, still }) ?? {}
    },
    resize(m) {
      size = m.size
      fit()
    },
    focus: (m) => (focused = m.on),
    mode: (m) => shown.mode?.(m.mode),
    pointer: (m) => shown.pointer?.(m.x, m.y),
    working: (m) => shown.working?.(m.count),
    composer: (m) => shown.composer?.(m.box),
    event: (m) => shown.event?.(m.name, m.box),
  }

  self.scene = (f) => {
    make = f
  }
  self.onmessage = (e) => {
    heard[e.data.type]?.(e.data)
    if (canvas) loop()
  }
}

let worker

const size = () => ({ width: innerWidth, height: innerHeight, ratio: devicePixelRatio })

function start(m) {
  worker?.terminate()
  const old = document.querySelector('canvas')
  const canvas = document.createElement('canvas')
  old.replaceWith(canvas)
  const url = URL.createObjectURL(new Blob([`(${stage})();\n`, m.code], { type: 'text/javascript' }))
  worker = new Worker(url)
  worker.onerror = (e) => {
    worker.terminate()
    canvas.remove()
    parent.postMessage({ type: 'failed', message: e.message }, '*')
  }
  const drawn = canvas.transferControlToOffscreen()
  const moved = Object.values(m.files).filter((f) => f instanceof ArrayBuffer || f instanceof ImageBitmap)
  worker.postMessage({ type: 'start', canvas: drawn, size: size(), mode: m.mode, layer: m.layer, files: m.files, still: m.still }, [
    drawn,
    ...moved,
  ])
}

addEventListener('resize', () => worker?.postMessage({ type: 'resize', size: size() }))
addEventListener('message', (e) => {
  if (e.source !== parent) return
  if (e.data.type === 'start') start(e.data)
  else worker?.postMessage(e.data)
})
parent.postMessage({ type: 'ready' }, '*')
