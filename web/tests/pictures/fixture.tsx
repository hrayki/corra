import '../../src/index.css'
import { render } from 'solid-js/web'
import { PictureViewer, viewPicture } from '../../src/ui/pictures'

const tall = new URLSearchParams(location.search).has('tall')
const [w, h] = tall ? [900, 3600] : [1600, 1200]

const src = `data:image/svg+xml,${encodeURIComponent(
  `<svg xmlns='http://www.w3.org/2000/svg' width='${w}' height='${h}'><rect width='${w}' height='${h}' fill='#c94'/><circle cx='${w / 2}' cy='${h / 2}' r='300' fill='#145'/></svg>`,
)}`

render(
  () => (
    <div>
      <PictureViewer />
      <button type="button" onClick={() => viewPicture(src)}>
        Open image
      </button>
    </div>
  ),
  document.getElementById('root')!,
)
