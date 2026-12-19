import { create } from 'zustand'
import { api } from '@/api/client'
import { useApp } from './app'

export type ToolPermission = 'allow' | 'ask' | 'deny'

export interface ToolGroupInfo {
  id: string
  name: string
  description: string
  destructive: boolean
  sandboxed: boolean
  always_ask: boolean
  permission: ToolPermission
  effective: ToolPermission
  enabled: boolean
  tools: string[]
}

export interface WorkspaceRoot {
  path: string
  mode: 'read' | 'readwrite'
  label: string
  builtin: boolean
  exists: boolean
  default: boolean
}

export interface ToolsInfo {
  groups: ToolGroupInfo[]
  roots: WorkspaceRoot[]
  snapshot: boolean
  shell_allowlist: string[]
  sandbox: { ready: boolean; path: string; packages_wanted: string[]; setting_up: boolean }
  approvals: Approval[]
}

export interface ToolActivity {
  id: string
  name: string
  group: string
  title: string
  status: 'ok' | 'error' | 'denied'
  error: string | null
  preview: string
  duration_ms: number
  snapshot: string | null
  files: string[]
  files_abs: string[]
  approval: string | null
  started_at: number
}

export interface Approval {
  id: string
  tool: string
  group: string
  title: string
  detail: string
  context: { conversation_id?: string; message_id?: string; run_id?: string; step_id?: string; session_id?: string; turn_id?: string }
  created_at: number
}

interface ToolsState {
  info: ToolsInfo | null
  activity: ToolActivity[]
  approvals: Approval[]
  sandboxLog: string[]
  refresh: () => Promise<void>
  refreshActivity: () => Promise<void>
  setGroup: (id: string, patch: { permission?: ToolPermission; enabled?: boolean }) => Promise<void>
  addRoot: (path: string, mode: 'read' | 'readwrite') => Promise<void>
  removeRoot: (path: string) => Promise<void>
  setSnapshot: (on: boolean) => Promise<void>
  setupSandbox: () => Promise<void>
  answer: (id: string, approve: boolean, remember?: boolean) => Promise<void>
  restore: (snapshot: string) => Promise<void>
  onEvent: (type: string, data: unknown) => void
}

const fail = (e: unknown): void => {
  const msg = e instanceof Error ? e.message : String(e)
  useApp.getState().toast(/\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg, 'error')
}

export const useTools = create<ToolsState>((set, get) => ({
  info: null,
  activity: [],
  approvals: [],
  sandboxLog: [],

  refresh: async () => {
    try {
      const info = await api<ToolsInfo>('/api/tools')
      set({ info, approvals: info.approvals })
    } catch (e) {
      console.warn('Could not load tools', e)
    }
  },
  refreshActivity: async () => {
    try {
      set({ activity: (await api<{ activity: ToolActivity[] }>('/api/tools/activity')).activity })
    } catch (e) {
      console.warn('Could not load tool activity', e)
    }
  },
  setGroup: async (id, patch) => {
    try {
      set({ info: await api<ToolsInfo>(`/api/tools/groups/${id}`, { method: 'PUT', body: JSON.stringify(patch) }) })
    } catch (e) {
      fail(e)
    }
  },
  addRoot: async (path, mode) => {
    try {
      set({ info: await api<ToolsInfo>('/api/tools/roots', { method: 'POST', body: JSON.stringify({ path, mode }) }) })
    } catch (e) {
      fail(e)
    }
  },
  removeRoot: async (path) => {
    try {
      set({ info: await api<ToolsInfo>(`/api/tools/roots?path=${encodeURIComponent(path)}`, { method: 'DELETE' }) })
    } catch (e) {
      fail(e)
    }
  },
  setSnapshot: async (snapshot) => {
    try {
      set({ info: await api<ToolsInfo>('/api/tools/settings', { method: 'PUT', body: JSON.stringify({ snapshot }) }) })
    } catch (e) {
      fail(e)
    }
  },
  setupSandbox: async () => {
    set({ sandboxLog: [] })
    try {
      await api('/api/tools/sandbox/setup', { method: 'POST' })
      void get().refresh()
    } catch (e) {
      fail(e)
    }
  },
  answer: async (id, approve, remember = false) => {
    set({ approvals: get().approvals.filter((a) => a.id !== id) })
    try {
      await api(`/api/approvals/${id}`, { method: 'POST', body: JSON.stringify({ approve, remember }) })
    } catch (e) {
      fail(e)
    }
  },
  restore: async (snapshot) => {
    try {
      const r = await api<{ restored: string }>('/api/tools/snapshots/restore', { method: 'POST', body: JSON.stringify({ snapshot }) })
      useApp.getState().toast(`Restored ${r.restored}`)
    } catch (e) {
      fail(e)
    }
  },

  onEvent: (type, data) => {
    const d = data as Record<string, unknown>
    switch (type) {
      case 'tools.changed':
        void get().refresh()
        break
      case 'tool.activity':
        set({ activity: [d as unknown as ToolActivity, ...get().activity.filter((a) => a.id !== d.id)].slice(0, 200) })
        break
      case 'approval.requested':
        set({ approvals: [...get().approvals.filter((a) => a.id !== d.id), d as unknown as Approval] })
        break
      case 'approval.resolved':
        set({ approvals: get().approvals.filter((a) => a.id !== d.id) })
        break
      case 'tools.sandbox': {
        set({ sandboxLog: [...get().sandboxLog, String(d.line)].slice(-200) })
        if (d.done) {
          useApp.getState().toast(d.ok ? 'Python sandbox is ready' : `Sandbox setup failed: ${String(d.line)}`, d.ok ? 'ok' : 'error')
          void get().refresh()
        }
        break
      }
    }
  }
}))

/** Preview URL for an image in a connected folder (served by the engine). */
export const filePreviewUrl = (absPath: string, backend: string): string => `${backend}/api/tools/file?path=${encodeURIComponent(absPath)}`
