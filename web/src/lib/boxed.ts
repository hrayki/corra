export function boxed(css: string, url: (name: string) => string | undefined): CSSStyleSheet {
  const local = css.replace(/:root\b/g, ':scope').replace(/url\(\s*(['"]?)(?:\.\/)?([\w.-]+)\1\s*\)/g, (whole, _quote, name: string) => {
    const at = url(name)
    return at ? `url("${at}")` : whole
  })
  const sheet = new CSSStyleSheet()
  sheet.replaceSync(`@scope (:root) to ([data-safe]) {${local}\n}`)
  if (sheet.cssRules.length !== 1) throw new Error('its styles step outside their box')
  return sheet
}
