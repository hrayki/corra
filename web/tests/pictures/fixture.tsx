import '../../src/index.css'
import { render } from 'solid-js/web'
import { Picture, PictureViewer, viewPicture } from '../../src/ui/pictures'

const tall = new URLSearchParams(location.search).has('tall')
const [w, h] = tall ? [900, 3600] : [1600, 1200]

const square = (fill: string) =>
  `data:image/svg+xml,${encodeURIComponent(`<svg xmlns='http://www.w3.org/2000/svg' width='600' height='600'><rect width='600' height='600' fill='${fill}'/></svg>`)}`

const src = `data:image/svg+xml,${encodeURIComponent(
  `<svg xmlns='http://www.w3.org/2000/svg' width='${w}' height='${h}'><rect width='${w}' height='${h}' fill='#c94'/><circle cx='${w / 2}' cy='${h / 2}' r='300' fill='#145'/></svg>`,
)}`

render(
  () => (
    <div>
      <PictureViewer />
      <button type="button" onClick={(e) => viewPicture(src, e.currentTarget)}>
        Open image
      </button>
      <div data-ui="timeline">
        <Picture src={square('red')} alt="red" class="size-14" />
        <Picture src={square('green')} alt="green" class="size-14" />
        <Picture src={square('blue')} alt="blue" class="size-14" />
      </div>
    </div>
  ),
  document.getElementById('root')!,
)
