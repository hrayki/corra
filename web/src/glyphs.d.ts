declare module '~glyph/*' {
  const Glyph: (props: import('./ui/glyph').GlyphProps) => import('solid-js').JSX.Element
  export default Glyph
}
