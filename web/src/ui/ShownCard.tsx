import { Match, Switch } from 'solid-js'
import { isPage, pageText } from '../lib/shown'
import { blobSrc } from '../lib/upload'
import type { ItemBody } from '../proto/ItemBody'
import { PageFrame } from './PageFrame'
import { Picture } from './pictures'

type Shown = Extract<ItemBody, { type: 'shown' }>

export function ShownCard(props: { item: Shown }) {
  const title = () => props.item.title || props.item.file.name || ''
  return (
    <Switch>
      <Match when={isPage(props.item.file)}>
        <PageFrame src="/page.html" title={title()} known={props.item.file.sha256} load={() => pageText(props.item.file)} />
      </Match>
      <Match when={true}>
        <figure class="my-3">
          <Picture
            class="max-h-[70vh] max-w-full rounded-xl border border-line object-contain"
            src={blobSrc(props.item.file.sha256, props.item.file.media_type)}
            alt={title()}
          />
          <figcaption class="mt-1.5 truncate text-[12.5px] text-mute">{title()}</figcaption>
        </figure>
      </Match>
    </Switch>
  )
}
