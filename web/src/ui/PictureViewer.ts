import { copyPicture } from '../lib/clipboard'

const MAX = 4
const CLICK = 2
const STEP = 1.25
const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches

const TAP = 3
const SWIPE = 56

type Finger = { x: number; y: number }

const middle = ([a, b]: Finger[]): Finger => ({ x: (a!.x + b!.x) / 2, y: (a!.y + b!.y) / 2 })
const apart = ([a, b]: Finger[]) => Math.hypot(a!.x - b!.x, a!.y - b!.y) || 1

export function PictureViewer(props: { pictures: string[]; start: number; onClose: () => void }) {
  const root = document.createElement('div')
  root.className = 'fixed inset-0 z-50 flex touch-none items-center justify-center overscroll-contain bg-black/80 p-4 sm:p-10'
  root.setAttribute('role', 'dialog')
  root.setAttribute('aria-label', 'Image')
  root.setAttribute('aria-modal', 'true')

  const img = document.createElement('img')
  img.className = 'h-auto max-h-full w-auto min-h-0 max-w-full min-w-0 rounded-lg object-contain shadow-2xl select-none'
  let at = props.start
  img.src = props.pictures[at]!
  img.alt = ''
  img.draggable = false
  img.tabIndex = -1
  img.dataset.copies = ''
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
  const plate = 'absolute bg-black/55 ring-1 ring-white/15'
  const closeBtn = btn('Close', '×', 'Close', `${plate} top-4 right-4 text-[18px] leading-none ${chromeBtn}`)
  root.append(closeBtn)

  const step = 'top-1/2 -translate-y-1/2 pb-[3px] text-[24px] leading-none max-md:size-11'
  const prevBtn = btn('Previous picture', '‹', 'Previous picture (←)', `${plate} ${step} left-4 pr-[2px] ${chromeBtn}`)
  const nextBtn = btn('Next picture', '›', 'Next picture (→)', `${plate} ${step} right-4 pl-[2px] ${chromeBtn}`)
  const count = document.createElement('span')
  count.className = `${plate} top-4 left-1/2 flex h-9 -translate-x-1/2 items-center rounded-full px-3 text-[12.5px] text-white tabular-nums`
  count.setAttribute('role', 'status')
  if (props.pictures.length > 1) root.append(count, prevBtn, nextBtn)

  const chrome = document.createElement('div')
  chrome.className = `${plate} bottom-4 left-1/2 flex -translate-x-1/2 items-center gap-1 rounded-full p-1 text-white`
  const outBtn = btn('Zoom out', '−', 'Zoom out (−)', chromeBtn)
  const pctBtn = btn(
    'Reset zoom',
    '100%',
    'Reset zoom (0)',
    'min-w-14 px-1 text-center text-[12.5px] tabular-nums hover:bg-white/20 rounded-full h-9',
  )
  const inBtn = btn('Zoom in', '+', 'Zoom in (+)', chromeBtn)
  const copyBtn = btn('Copy image', 'Copy', 'Copy image (Ctrl+C)', 'h-9 min-w-16 rounded-full px-3 text-[12.5px] hover:bg-white/20')
  const rule = document.createElement('span')
  rule.className = 'h-4 w-px bg-white/20'
  chrome.append(outBtn, pctBtn, inBtn, rule, copyBtn)
  root.append(chrome)

  let scale = 1
  let ox = 0
  let oy = 0
  let dragging = false
  let suppressClick = false
  let pan: { x: number; y: number; ox: number; oy: number } | null = null
  let pinch: { apart: number; scale: number; x: number; y: number } | null = null
  const fingers = new Map<number, Finger>()

  const actualSize = () => img.naturalWidth / (img.offsetWidth || 1)
  const largest = () => Math.max(MAX, actualSize())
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
    inBtn.disabled = scale >= largest()
    for (const b of [prevBtn, nextBtn]) b.classList.toggle('max-md:invisible', scale > 1)
    prevBtn.disabled = at === 0
    nextBtn.disabled = at === props.pictures.length - 1
    count.textContent = `${at + 1} of ${props.pictures.length}`
    if (document.activeElement instanceof HTMLButtonElement && document.activeElement.disabled && root.contains(document.activeElement))
      closeBtn.focus()
  }
  const reset = () => {
    scale = 1
    ox = 0
    oy = 0
    render()
  }
  const go = (by: number) => {
    const next = at + by
    if (!props.pictures[next]) return false
    at = next
    img.src = props.pictures[at]!
    dragging = true
    reset()
    dragging = false
    for (const near of [at + 1, at - 1]) if (props.pictures[near]) new Image().src = props.pictures[near]!
    return true
  }
  let copied: ReturnType<typeof setTimeout> | undefined
  const copy = async () => {
    if (!(await copyPicture(props.pictures[at]!))) return
    clearTimeout(copied)
    copyBtn.textContent = 'Copied'
    copied = setTimeout(() => (copyBtn.textContent = 'Copy'), 1500)
  }
  const zoomTo = (next: number, px?: number, py?: number) => {
    const target = Math.min(largest(), Math.max(1, next))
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
    if (suppressClick) suppressClick = false
    else if (e.target === root) props.onClose()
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
    } else if (e.key.toLowerCase() === 'c' && (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey) {
      e.preventDefault()
      void copy()
    } else if (e.key === '+' || e.key === '=') zoomBy(STEP)
    else if (e.key === '-' || e.key === '_') zoomBy(1 / STEP)
    else if (e.key === '0') reset()
    else if (e.key === 'ArrowLeft') go(-1)
    else if (e.key === 'ArrowRight') go(1)
  }
  img.addEventListener('click', (e) => {
    e.stopPropagation()
    if (suppressClick) {
      suppressClick = false
      return
    }
    if (e.detail > 1) return
    if (scale > 1) reset()
    else zoomTo(Math.max(CLICK, actualSize()), e.clientX, e.clientY)
  })
  const hold = () => {
    const [one, two] = [...fingers.values()]
    pan = null
    pinch = null
    if (one && two) {
      const mid = middle([one, two])
      pinch = {
        apart: apart([one, two]),
        scale,
        x: (mid.x - root.clientWidth / 2 - ox) / scale,
        y: (mid.y - root.clientHeight / 2 - oy) / scale,
      }
    } else if (one) pan = { ...one, ox, oy }
    dragging = !!pinch || (!!pan && scale > 1)
    render()
  }
  root.addEventListener('pointerdown', (e) => {
    if (e.target !== root && e.target !== img) return
    if (!fingers.size) suppressClick = false
    fingers.set(e.pointerId, { x: e.clientX, y: e.clientY })
    ;(e.target as Element).setPointerCapture(e.pointerId)
    hold()
  })
  root.addEventListener('pointermove', (e) => {
    if (!fingers.has(e.pointerId)) return
    fingers.set(e.pointerId, { x: e.clientX, y: e.clientY })
    if (pinch) {
      const both = [...fingers.values()]
      const mid = middle(both)
      suppressClick = true
      scale = Math.min(largest(), Math.max(1, (pinch.scale * apart(both)) / pinch.apart))
      ox = clamp(mid.x - root.clientWidth / 2 - pinch.x * scale, img.offsetWidth * scale, root.clientWidth)
      oy = clamp(mid.y - root.clientHeight / 2 - pinch.y * scale, img.offsetHeight * scale, root.clientHeight)
      render()
      return
    }
    if (!pan) return
    const dx = e.clientX - pan.x
    const dy = e.clientY - pan.y
    if (!suppressClick && Math.hypot(dx, dy) <= TAP) return
    if (scale > 1) {
      ox = clamp(pan.ox + dx, img.offsetWidth * scale, root.clientWidth)
      oy = clamp(pan.oy + dy, img.offsetHeight * scale, root.clientHeight)
    } else if (e.pointerType === 'mouse' || props.pictures.length < 2) return
    else {
      const edge = dx > 0 ? at === 0 : at === props.pictures.length - 1
      ox = edge ? dx / 4 : dx
      dragging = true
    }
    suppressClick = true
    render()
  })
  const lift = (e: PointerEvent) => {
    if (!fingers.delete(e.pointerId)) return
    const swiped = scale <= 1 && !pinch && Math.abs(ox) > SWIPE && e.type === 'pointerup' ? ox : 0
    if (scale <= 1) ox = oy = 0
    hold()
    if (swiped) go(swiped > 0 ? -1 : 1)
  }
  root.addEventListener('pointerup', lift)
  root.addEventListener('pointercancel', lift)
  prevBtn.addEventListener('click', () => go(-1))
  nextBtn.addEventListener('click', () => go(1))
  closeBtn.addEventListener('click', () => props.onClose())
  outBtn.addEventListener('click', () => zoomBy(1 / STEP))
  inBtn.addEventListener('click', () => zoomBy(STEP))
  pctBtn.addEventListener('click', () => reset())
  copyBtn.addEventListener('click', () => void copy())

  render()
  queueMicrotask(() => closeBtn.focus())
  return root
}
