import { toastHere } from './toast'

export async function copyText(text: string): Promise<boolean> {
  const tell = toastHere()
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    tell("Couldn't copy it. Select the text and copy it by hand.")
    return false
  }
}

const NO_SIZE = 1024

async function asPng(src: string): Promise<Blob> {
  const img = new Image()
  img.src = src
  await img.decode()
  const canvas = document.createElement('canvas')
  canvas.width = img.naturalWidth || NO_SIZE
  canvas.height = img.naturalHeight || NO_SIZE
  canvas.getContext('2d')!.drawImage(img, 0, 0, canvas.width, canvas.height)
  return new Promise((done, failed) =>
    canvas.toBlob((b) => (b ? done(b) : failed(new Error("the image couldn't be turned into a PNG"))), 'image/png'),
  )
}

export async function copyPicture(src: string): Promise<boolean> {
  const tell = toastHere()
  try {
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': asPng(src) })])
    return true
  } catch (e) {
    console.warn("couldn't copy an image", e)
    tell("Couldn't copy the image.")
    return false
  }
}
