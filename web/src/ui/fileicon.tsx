import { fileKind } from '../lib/filekind'

const DRAWN = import.meta.glob<string>(
  '/node_modules/material-icon-theme/icons/{astro,audio,c,certificate,console,cpp,csharp,css,dart,database,docker,document,elixir,folder,font,git,go,graphql,h,haskell,hpp,html,image,java,javascript,json,jupyter,kotlin,lock,log,lua,makefile,markdown,nix,nodejs,pdf,php,powershell,prisma,python,r,react,react_ts,ruby,rust,sass,settings,svelte,svg,swift,table,terraform,test-js,test-ts,toml,tsconfig,tune,typescript,video,vue,webassembly,xml,yaml,zig,zip}.svg',
  { eager: true, query: '?url', import: 'default' },
)

export const fileIconSrc = (path: string) => DRAWN[`/node_modules/material-icon-theme/icons/${fileKind(path)}.svg`]

export function FileIcon(props: { path: string; size?: number; class?: string }) {
  return (
    <img
      src={fileIconSrc(props.path)}
      width={props.size ?? 15}
      height={props.size ?? 15}
      alt=""
      draggable={false}
      class={`shrink-0 ${props.class ?? ''}`}
    />
  )
}
