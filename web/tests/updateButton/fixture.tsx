import '../../src/index.css'
import { render } from 'solid-js/web'
import { UpdateButton } from '../../src/ui/UpdateButton'
import { setState } from '../../src/lib/state'

setState({ hubLoaded: true, conn: 'open', hubUpdate: { version: 'v0.2.0' } })

render(() => <UpdateButton />, document.getElementById('root')!)
