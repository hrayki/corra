const MAX = 4
const STEP = 1.25
const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches

export function PictureViewer(props: { src: string; onClose: () => void }) {
  const root = document.createElement('div')
  root.className = 'fixed inset-0 z-50 flex items-center justify-center overscroll-contain bg-black/80 p-4 sm:p-10'
  root.setAttribute('role', 'dialog')
  root.setAttribute('aria-label', 'Image')
  root.setAttribute('aria-modal', 'true')

  const img = document.createElement('img')
  img.className = 'h-auto max-h-full w-auto min-h-0 max-w-full min-w-0 touch-none rounded-lg object-contain shadow-2xl select-none'
  img.src = props.src
  img.alt = ''
  img.draggable = false
  img.tabIndex = -1
  root.append(img)

  const btn = (label: string, text: string, title: string, cls: string) => {
    const b = document.createElement('button')
    b.type = 'button'
    b.dataset.ui = 'button'
    b.setAttribute('aria-label', label)
    b.title = title
    b.className = cls
    b.textContent = text
    return b
  }
  const chromeBtn =
    'flex size-9 items-center justify-center rounded-full text-white hover:bg-white/20 disabled:pointer-events-none disabled:opacity-40'
  const closeBtn = btn('Close', '×', 'Close', `absolute top-4 right-4 bg-white/10 text-[18px] leading-none ${chromeBtn}`)
  root.append(closeBtn)

  const chrome = document.createElement('div')
  chrome.className = 'absolute bottom-4 left-1/2 flex -translate-x-1/2 items-center gap-1 rounded-full bg-white/10 p-1 text-white'
  const outBtn = btn('Zoom out', '−', 'Zoom out (−)', chromeBtn)
  const pctBtn = btn(
    'Reset zoom',
    '100%',
    'Reset zoom (0)',
    'min-w-14 px-1 text-center text-[12.5px] tabular-nums hover:bg-white/20 rounded-full h-9',
  )
  const inBtn = btn('Zoom in', '+', 'Zoom in (+)', chromeBtn)
  chrome.append(outBtn, pctBtn, inBtn)
  root.append(chrome)

  let scale = 1
  let ox = 0
  let oy = 0
  let dragging = false
  let suppressClick = false
  let clickTimer: number | undefined
  let drag: { id: number; x: number; y: number; ox: number; oy: number; moved: boolean } | null = null

  const clamp = (v: number, scaled: number, room: number) => {
    const m = Math.max(0, (scaled - room) / 2)
    return Math.min(m, Math.max(-m, v))
  }
  const render = () => {
    img.style.transform = `translate(${ox}px, ${oy}px) scale(${scale})`
    img.style.transition = dragging || reduceMotion ? 'none' : 'transform 150ms ease-out'
    img.classList.toggle('cursor-zoom-in', scale <= 1)
    img.classList.toggle('cursor-grab', scale > 1 && !dragging)
    img.classList.toggle('cursor-grabbing', dragging)
    root.classList.toggle('cursor-zoom-out', scale <= 1)
    pctBtn.textContent = `${Math.round(scale * 100)}%`
    outBtn.disabled = scale <= 1
    inBtn.disabled = scale >= MAX
    if (document.activeElement instanceof HTMLButtonElement && document.activeElement.disabled && root.contains(document.activeElement))
      closeBtn.focus()
  }
  const reset = () => {
    scale = 1
    ox = 0
    oy = 0
    render()
  }
  const zoomTo = (next: number, px?: number, py?: number) => {
    const target = Math.min(MAX, Math.max(1, next))
    if (target === scale) return
    if (target <= 1) {
      reset()
      return
    }
    if (px !== undefined && py !== undefined) {
      const lx = (px - root.clientWidth / 2 - ox) / scale
      const ly = (py - root.clientHeight / 2 - oy) / scale
      ox = clamp(ox + (scale - target) * lx, img.offsetWidth * target, root.clientWidth)
      oy = clamp(oy + (scale - target) * ly, img.offsetHeight * target, root.clientHeight)
    } else {
      ox = clamp(ox, img.offsetWidth * target, root.clientWidth)
      oy = clamp(oy, img.offsetHeight * target, root.clientHeight)
    }
    scale = target
    render()
  }
  const zoomBy = (f: number, px?: number, py?: number) => zoomTo(scale * f, px, py)

  root.addEventListener('click', (e) => {
    if (e.target === root) props.onClose()
  })
  root.addEventListener(
    'wheel',
    (e) => {
      e.preventDefault()
      const d = e.deltaY * (e.deltaMode === 1 ? 16 : 1)
      zoomBy(Math.exp(-d * 0.0015), e.clientX, e.clientY)
    },
    { passive: false },
  )
  root.onkeydown = (e) => {
    if (e.key === 'Tab') {
      const btns = [...root.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')]
      if (!btns.length) return
      e.preventDefault()
      const i = btns.indexOf(document.activeElement as HTMLButtonElement)
      btns[e.shiftKey ? (i <= 0 ? btns.length - 1 : i - 1) : (i + 1) % btns.length].focus()
    } else if (e.key === '+' || e.key === '=') zoomBy(STEP)
    else if (e.key === '-' || e.key === '_') zoomBy(1 / STEP)
    else if (e.key === '0') reset()
  }
  img.addEventListener('click', (e) => {
    e.stopPropagation()
    if (suppressClick) {
      suppressClick = false
      return
    }
    if (scale > 1) return
    window.clearTimeout(clickTimer)
    clickTimer = window.setTimeout(() => props.onClose(), 260)
  })
  img.addEventListener('dblclick', (e) => {
    e.stopPropagation()
    window.clearTimeout(clickTimer)
    if (scale > 1) reset()
    else zoomTo(2, e.clientX, e.clientY)
  })
  const panTo = (dx: number, dy: number) => {
    if (!drag) return
    ox = clamp(drag.ox + dx, img.offsetWidth * scale, root.clientWidth)
    oy = clamp(drag.oy + dy, img.offsetHeight * scale, root.clientHeight)
    render()
  }
  img.addEventListener('pointerdown', (e) => {
    suppressClick = false
    if (scale <= 1) return
    drag = { id: e.pointerId, x: e.clientX, y: e.clientY, ox, oy, moved: false }
    dragging = true
    img.setPointerCapture(e.pointerId)
    render()
  })
  img.addEventListener('pointermove', (e) => {
    if (!drag || drag.id !== e.pointerId) return
    const dx = e.clientX - drag.x
    const dy = e.clientY - drag.y
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) drag.moved = true
    if (drag.moved) panTo(dx, dy)
  })
  const endDrag = (e: PointerEvent) => {
    if (!drag || drag.id !== e.pointerId) return
    suppressClick = drag.moved
    drag = null
    dragging = false
    render()
  }
  img.addEventListener('pointerup', endDrag)
  img.addEventListener('pointercancel', endDrag)
  closeBtn.addEventListener('click', () => props.onClose())
  outBtn.addEventListener('click', () => zoomBy(1 / STEP))
  inBtn.addEventListener('click', () => zoomBy(STEP))
  pctBtn.addEventListener('click', () => reset())

  render()
  queueMicrotask(() => closeBtn.focus())
  return root
}
