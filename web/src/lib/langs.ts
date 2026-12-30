export const LANGS = [
  'typescript',
  'tsx',
  'javascript',
  'jsx',
  'json',
  'rust',
  'python',
  'bash',
  'go',
  'html',
  'css',
  'toml',
  'yaml',
  'markdown',
  'sql',
  'diff',
  'kotlin',
  'java',
  'swift',
  'c',
  'cpp',
  'dockerfile',
] as const

export type Lang = (typeof LANGS)[number]

const isLang = (name: string): name is Lang => LANGS.some((l) => l === name)

const ALIAS: Record<string, Lang> = {
  ts: 'typescript',
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  rs: 'rust',
  py: 'python',
  sh: 'bash',
  shell: 'bash',
  zsh: 'bash',
  yml: 'yaml',
  md: 'markdown',
  kt: 'kotlin',
  kts: 'kotlin',
  h: 'c',
  hpp: 'cpp',
  cc: 'cpp',
  'c++': 'cpp',
  htm: 'html',
  svelte: 'html',
  vue: 'html',
  jsonc: 'json',
  docker: 'dockerfile',
  patch: 'diff',
}

export function langOf(nameOrExt: string): Lang | undefined {
  const k = nameOrExt.toLowerCase()
  const l = ALIAS[k] ?? k
  return isLang(l) ? l : undefined
}

export function langOfPath(path: string): Lang | undefined {
  const base = path.split('/').pop() ?? ''
  if (/^dockerfile/i.test(base)) return 'dockerfile'
  const ext = base.includes('.') ? base.split('.').pop()! : ''
  return langOf(ext)
}
