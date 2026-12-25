import { splitProps, type JSX } from 'solid-js'

export type GlyphProps = JSX.SvgSVGAttributes<SVGSVGElement> & { size?: number }

export const glyph = (name: string, paths: string) => (props: GlyphProps) => {
  const [own, rest] = splitProps(props, ['size'])
  return (
    <svg
      data-glyph={name}
      width={own.size ?? 18}
      height={own.size ?? 18}
      viewBox="0 0 256 256"
      fill="currentColor"
      aria-hidden="true"
      {...rest}
      innerHTML={paths}
    />
  )
}
