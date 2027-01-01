import type { OmarchyTheme } from '../../../desktop/src/shared/bridge.ts'

export type { OmarchyTheme }

type Rgb = [number, number, number]

const rgb = (hex: string): Rgb => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) as Rgb

const hex = (c: Rgb) => '#' + c.map((x) => Math.round(x).toString(16).padStart(2, '0')).join('')

const mix = (from: string, to: string, t: number) => {
  const a = rgb(from)
  const b = rgb(to)
  return hex(a.map((x, i) => x + (b[i] - x) * t) as Rgb)
}

const luminance = (color: string) => {
  const [r, g, b] = rgb(color).map((x) => {
    const c = x / 255
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

export const contrast = (a: string, b: string) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x)
  return (hi + 0.05) / (lo + 0.05)
}

const ANSI = ['', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan'] as const

export function omarchyTokens(t: OmarchyTheme): Record<string, string> {
  const c = t.colors
  const dark = t.mode === 'dark'
  const bg = c.background ?? c.color0 ?? (dark ? '#121211' : '#fcfcfb')
  const rawInk = c.foreground ?? c.color7 ?? (dark ? '#eceae5' : '#1c1b19')
  const panel = mix(bg, rawInk, 0.035)
  const raised = dark ? mix(bg, rawInk, 0.05) : mix(bg, '#ffffff', 0.7)
  const surfaces = [bg, panel, raised]
  const readable = (color: string, target: string, least: number) => {
    if (surfaces.every((s) => contrast(color, s) >= least)) return color
    for (let t = 0.02; t <= 1; t += 0.02) {
      const mixed = mix(color, target, t)
      if (surfaces.every((s) => contrast(mixed, s) >= least)) return mixed
    }
    return target
  }
  const ink = readable(rawInk, dark ? '#ffffff' : '#000000', 7)
  const toward = (most: number, least: number) => {
    for (let t = most; t > 0; t -= 0.02) {
      const mixed = mix(ink, bg, t)
      if (surfaces.every((s) => contrast(mixed, s) >= least)) return mixed
    }
    return ink
  }
  const named = (name: string, n: number) => c[name] ?? c[`color${n}`]
  const accent = readable(c.accent ?? c.blue ?? c.color4 ?? ink, ink, 3)
  const status = (color: string) => readable(color, ink, 3)
  const selection = c.selection ?? c.selection_background
  const tokens: Record<string, string> = {
    '--bg': bg,
    '--ink': ink,
    '--panel': panel,
    '--raised': raised,
    '--line': mix(bg, ink, 0.12),
    '--mute': toward(0.4, 4.5),
    '--faint': toward(0.62, 3),
    '--accent': accent,
    '--ok': status(named('green', 2) ?? accent),
    '--warn': status(named('yellow', 3) ?? accent),
    '--bad': status(named('red', 1) ?? accent),
    '--done': status(named('blue', 4) ?? accent),
    '--step-read': status(named('blue', 4) ?? accent),
    '--step-find': status(named('magenta', 5) ?? accent),
    '--step-edit': status(c.orange ?? accent),
    '--step-run': status(named('green', 2) ?? accent),
    '--step-test': status(named('cyan', 6) ?? accent),
    '--step-web': status(named('yellow', 3) ?? accent),
    '--step-agent': status(named('blue', 4) ?? accent),
    '--step-ask': status(named('yellow', 3) ?? accent),
    '--series-1': c.orange ?? named('yellow', 3) ?? accent,
    '--series-2': named('cyan', 6) ?? named('green', 2) ?? accent,
    '--series-3': named('blue', 4) ?? accent,
    '--series-4': named('yellow', 3) ?? accent,
    '--series-5': named('magenta', 5) ?? accent,
    '--selection': selection && contrast(ink, selection) >= 3 ? selection : mix(bg, accent, 0.28),
    '--shadow': dark
      ? '0 1px 2px rgb(0 0 0 / 0.3), 0 8px 28px -8px rgb(0 0 0 / 0.6)'
      : '0 1px 2px rgb(0 0 0 / 0.04), 0 6px 24px -8px rgb(0 0 0 / 0.1)',
    'color-scheme': t.mode,
  }
  const ansi = [
    c.color0 ?? bg,
    ...ANSI.slice(1).map((name, i) => c[`color${i + 1}`] ?? c[name]),
    c.color7 ?? ink,
    c.color8 ?? c.muted,
    ...ANSI.slice(1).map((name, i) => c[`color${i + 9}`] ?? c[`bright_${name}`] ?? c[name]),
    c.color15 ?? c.bright_foreground ?? ink,
  ]
  ansi.forEach((v, i) => {
    if (v) tokens[`--ansi-${i}`] = v
  })
  if (t.font) tokens['--font-mono'] = `${JSON.stringify(t.font)}, 'JetBrains Mono Variable', ui-monospace, monospace`
  if (t.rounding !== undefined) tokens['--round'] = String(Math.min(Math.max(t.rounding, 0), 24) / 8)
  return tokens
}

export const omarchyName = (name: string) =>
  name
    .split(/[-_\s]+/)
    .filter(Boolean)
    .map((w) => w[0].toUpperCase() + w.slice(1))
    .join(' ') || 'Omarchy'
