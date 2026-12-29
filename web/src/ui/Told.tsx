import { For, Show } from 'solid-js'
import { href } from '../lib/route'

const PLACE = /(Settings › (?:General|Accounts|Agents|Threads|Machines|Hub))/

export function Told(props: { text: string }) {
  return (
    <For each={props.text.split(PLACE)}>
      {(part) => (
        <Show when={PLACE.test(part)} fallback={part}>
          <a
            href={href({ kind: 'settings', page: part.slice('Settings › '.length).toLowerCase() })}
            class="font-medium whitespace-nowrap underline underline-offset-2"
          >
            {part}
          </a>
        </Show>
      )}
    </For>
  )
}
