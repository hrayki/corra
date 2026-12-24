function stage() {
  const BUSY_FPS = 60
  const CALM_FPS = 30
  const IDLE_FPS = 15
  const SLOW_MS = 26
  let make
  let shown = {}
  let canvas
  let size = { width: 1, height: 1, ratio: 1 }
  let still = false
  let focused = true
  let hidden = false
  let scale = 1
  let last = 0
  let slow = 0
  let drawing = false
  let zero = 0
  const clock = () => performance.timeOrigin + performance.now() - zero
  const next = self.requestAnimationFrame ? (f) => self.requestAnimationFrame(f) : (f) => setTimeout(f, 16)

  let refit = false
  const fit = () => {
    refit = false
    const ratio = Math.min(size.ratio, 2) * scale
    canvas.width = Math.max(1, Math.round(size.width * ratio))
    canvas.height = Math.max(1, Math.round(size.height * ratio))
    shown.resize?.({ width: size.width, height: size.height, ratio })
  }

  const draw = () => {
    drawing = false
    const now = clock()
    const since = now - last
    const due = 1000 / (!focused ? IDLE_FPS : shown.calm?.() ? CALM_FPS : BUSY_FPS) - 3
    if (last && since < due) return loop()
    last = now
    if (refit) fit()
    shown.frame?.(now / 1000, Math.min(since, 100) / 1000)
    if (still) return
    slow = focused && since > Math.max(SLOW_MS, due * 1.6) && since < 500 ? slow + 1 : Math.max(0, slow - 1)
    if (slow > 40 && scale > 0.4) {
      slow = 0
      scale *= 0.75
      refit = true
    }
    loop()
  }

  const loop = () => {
    if (drawing || hidden) return
    drawing = true
    next(draw)
  }

  const heard = {
    start(m) {
      canvas = m.canvas
      still = m.still
      zero = m.zero
      size = m.size
      const ratio = Math.min(size.ratio, 2)
      canvas.width = Math.max(1, Math.round(size.width * ratio))
      canvas.height = Math.max(1, Math.round(size.height * ratio))
      if (!make) throw new Error('the scene never called scene()')
      for (const lost of ['webglcontextlost', 'contextlost']) canvas.addEventListener(lost, () => self.postMessage({ type: 'lost' }))
      shown =
        make({ canvas, width: size.width, height: size.height, ratio, mode: m.mode, layer: m.layer, files: m.files, still, move }) ?? {}
    },
    resize(m) {
      size = m.size
      refit = true
    },
    focus: (m) => (focused = m.on),
    hidden: (m) => (hidden = m.on),
    mode: (m) => shown.mode?.(m.mode),
    pointer: (m) => shown.pointer?.(m.x, m.y),
    working: (m) => shown.working?.(m.count),
    composer: (m) => shown.composer?.(m.box),
    surfaces: (m) => shown.surfaces?.(m.list),
    press: (m) => shown.press?.(m.x, m.y),
    event: (m) => shown.event?.(m.name, m.box),
  }

  const move = (id, by) => self.postMessage({ type: 'move', id, by })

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
  const mine = worker
  const stop = (message) => {
    if (worker !== mine) return
    mine.terminate()
    worker = undefined
    canvas.replaceWith(document.createElement('canvas'))
    parent.postMessage({ type: 'failed', message }, '*')
  }
  worker.onerror = (e) => stop(e.message)
  worker.onmessage = (e) => (e.data.type === 'lost' ? stop('the browser dropped its drawing') : parent.postMessage(e.data, '*'))
  worker.postMessage({ type: 'hidden', on: document.hidden })
  const drawn = canvas.transferControlToOffscreen()
  const moved = Object.values(m.files).filter((f) => f instanceof ArrayBuffer || f instanceof ImageBitmap)
  worker.postMessage(
    { type: 'start', canvas: drawn, size: size(), mode: m.mode, layer: m.layer, files: m.files, still: m.still, zero: m.zero },
    [drawn, ...moved],
  )
}

addEventListener('resize', () => worker?.postMessage({ type: 'resize', size: size() }))
addEventListener('visibilitychange', () => worker?.postMessage({ type: 'hidden', on: document.hidden }))
addEventListener('message', (e) => {
  if (e.source !== parent) return
  if (e.data.type === 'start') start(e.data)
  else worker?.postMessage(e.data)
})
parent.postMessage({ type: 'ready' }, '*')
