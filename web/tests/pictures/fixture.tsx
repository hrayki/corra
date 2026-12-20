import '../../src/index.css'
import { render } from 'solid-js/web'
import { PictureViewer, viewPicture } from '../../src/ui/pictures'

const src = `data:image/svg+xml,${encodeURIComponent(
  "<svg xmlns='http://www.w3.org/2000/svg' width='1600' height='1200'><rect width='1600' height='1200' fill='#c94'/><circle cx='800' cy='600' r='300' fill='#145'/></svg>",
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
