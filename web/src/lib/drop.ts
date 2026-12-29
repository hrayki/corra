import { createSignal, onCleanup } from 'solid-js'

type Taker = { page: () => Element; take: (files: File[]) => void }

const takers: Taker[] = []
const [filesOver, setFilesOver] = createSignal(false)
export { filesOver }

const carriesFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files')
const takerAt = (e: DragEvent) => takers.findLast((t) => e.target instanceof Node && t.page().contains(e.target))

export function takesFiles(page: () => Element, take: (files: File[]) => void) {
  const taker = { page, take }
  takers.push(taker)
  onCleanup(() => {
    takers.splice(takers.indexOf(taker), 1)
    setFilesOver(false)
  })
}

window.addEventListener('dragover', (e) => {
  if (!carriesFiles(e)) return
  e.preventDefault()
  const taken = !!takerAt(e)
  if (!taken) e.dataTransfer!.dropEffect = 'none'
  setFilesOver(taken)
})
window.addEventListener('dragleave', (e) => {
  if (!e.relatedTarget) setFilesOver(false)
})
window.addEventListener('drop', (e) => {
  if (!carriesFiles(e)) return
  e.preventDefault()
  setFilesOver(false)
  takerAt(e)?.take([...e.dataTransfer!.files])
})
