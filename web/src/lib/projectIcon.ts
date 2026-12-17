export const MAX_PROJECT_ICON_BYTES = 2 * 1024 * 1024

const ALLOWED = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/svg+xml'])
const EXTENSION = /\.(png|jpe?g|webp|svg)$/i

export function iconFileAllowed(file: { name: string; type: string }): boolean {
  if (ALLOWED.has(file.type)) return true
  if (file.type === 'image/jpg') return true
  return !file.type && EXTENSION.test(file.name)
}

export async function projectIconPng(file: File): Promise<string> {
  if (file.size > MAX_PROJECT_ICON_BYTES) throw new Error('Choose an image under 2 MB.')
  if (!iconFileAllowed(file)) throw new Error('Choose a PNG, JPEG, WebP or SVG image.')
  const url = URL.createObjectURL(file)
  try {
    const img = new Image()
    await new Promise<void>((resolve, reject) => {
      img.onload = () => resolve()
      img.onerror = () => reject(new Error("That image couldn't be read."))
      img.src = url
    })
    const size = 128
    const canvas = document.createElement('canvas')
    canvas.width = size
    canvas.height = size
    const ctx = canvas.getContext('2d')
    if (!ctx) throw new Error("This browser can't make the icon.")
    const width = img.naturalWidth || img.width || size
    const height = img.naturalHeight || img.height || size
    const scale = Math.min(size / width, size / height)
    const drawnWidth = Math.max(1, width * scale)
    const drawnHeight = Math.max(1, height * scale)
    ctx.clearRect(0, 0, size, size)
    ctx.imageSmoothingEnabled = true
    ctx.imageSmoothingQuality = 'high'
    ctx.drawImage(img, (size - drawnWidth) / 2, (size - drawnHeight) / 2, drawnWidth, drawnHeight)
    const blob = await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob((out) => (out ? resolve(out) : reject(new Error("Couldn't make the icon."))), 'image/png')
    })
    const bytes = new Uint8Array(await blob.arrayBuffer())
    let text = ''
    for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
    return btoa(text)
  } finally {
    URL.revokeObjectURL(url)
  }
}
