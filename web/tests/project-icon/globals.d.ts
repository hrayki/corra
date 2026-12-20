interface Window {
  iconCalls: { op: string; project?: string; png?: string }[]
  icons: string[]
  setHubConnection: (open: boolean) => void
  syncAuth: () => Promise<void>
}
