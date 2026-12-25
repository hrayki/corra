import '../../src/index.css'
import { render } from 'solid-js/web'
import { PictureViewer, viewPicture } from '../../src/ui/pictures'

const src = `data:image/svg+xml,${encodeURIComponent("<svg xmlns='http://www.w3.org/2000/svg' width='1600' height='1200'><rect width='1600' height='1200' fill='#c94'/></svg>")}`

render(
  () => (
    <div>
      <PictureViewer />
      <button type="button" onClick={(e) => viewPicture(src, e.currentTarget)}>
        Open image
      </button>
    </div>
  ),
  document.getElementById('root')!,
)
