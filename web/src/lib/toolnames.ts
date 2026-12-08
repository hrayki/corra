const LEGACY_ACP: Record<string, string> = {
  'acp:read': 'Read',
  'acp:edit': 'Edit',
  'acp:delete': 'Delete',
  'acp:move': 'Move',
  'acp:search': 'Grep',
  'acp:execute': 'Bash',
  'acp:think': 'Think',
  'acp:fetch': 'WebFetch',
  'acp:switch_mode': 'SwitchMode',
}

export function canonicalToolName(raw: string): string {
  if (LEGACY_ACP[raw]) return LEGACY_ACP[raw]
  const name = raw.trim()
  const bare = name.startsWith('Run mcp_') ? name.slice(4) : name
  const claude = /^mcp__(.+?)__(.+)$/.exec(bare)
  if (claude) return `${claude[1]}.${claude[2]}`
  const agy = /^mcp_([^_]+)_(.+)$/.exec(bare)
  if (agy) return `${agy[1]}.${agy[2]}`
  return name
}

export function mcpParts(name: string): { server: string; tool: string } | undefined {
  const m = /^([\w-]+)\.([\w.-]+)$/.exec(canonicalToolName(name))
  return m ? { server: m[1], tool: m[2] } : undefined
}
