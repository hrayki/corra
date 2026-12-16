export function mcpParts(name: string): { server: string; tool: string } | undefined {
  const m = /^([\w-]+)\.([\w.-]+)$/.exec(name)
  return m ? { server: m[1], tool: m[2] } : undefined
}
