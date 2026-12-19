import { create } from 'zustand'
import { api } from '@/api/client'
import { useApp } from './app'

/** A project as the engine stores it: a connected folder plus instructions and memory for every chat and task in it. */
export interface LiveProject {
  id: string
  name: string
  folder: string | null
  folder_exists: boolean
  folder_mode: 'read' | 'readwrite' | null
  description: string
  instructions: string
  memory: string[]
  conversation_count: number
  created_at: number
  updated_at: number
}

export interface ProjectFileNode {
  name: string
  type: 'file' | 'dir'
  size?: number | null
  path?: string
  generated?: boolean
  children?: ProjectFileNode[]
}

export interface ProjectArtifact {
  path: string
  name: string
  exists: boolean
  size: number | null
  task: string
  agent: string | null
  run_id: string
  conversation_id: string
  created_at: number | null
}

export interface NewProject {
  name: string
  folder?: string
  mode: 'read' | 'readwrite'
  description?: string
  instructions?: string
}

const ACTIVE_KEY = 'orqis.activeProject'

const readActive = (): string | null => {
  try {
    return localStorage.getItem(ACTIVE_KEY)
  } catch {
    return null
  }
}

const errorText = (e: unknown): string => {
  const msg = e instanceof Error ? e.message : String(e)
  return /\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg
}

interface ProjectsState {
  projects: LiveProject[]
  loaded: boolean
  /** New chats and agent tasks are created in this project (null: no project). */
  activeId: string | null
  /** Project selected on the Projects page. */
  selectedId: string | null
  setActive: (id: string | null) => void
  select: (id: string | null) => void
  refresh: () => Promise<void>
  create: (p: NewProject) => Promise<LiveProject | null>
  update: (id: string, patch: Partial<Pick<LiveProject, 'name' | 'description' | 'instructions' | 'memory'>> & { folder?: string; mode?: 'read' | 'readwrite' }) => Promise<boolean>
  remove: (id: string) => Promise<void>
}

export const useProjects = create<ProjectsState>((set, get) => ({
  projects: [],
  loaded: false,
  activeId: readActive(),
  selectedId: null,
  setActive: (activeId) => {
    try {
      if (activeId) localStorage.setItem(ACTIVE_KEY, activeId)
      else localStorage.removeItem(ACTIVE_KEY)
    } catch {
      /* storage unavailable */
    }
    set({ activeId })
  },
  select: (selectedId) => set({ selectedId }),

  refresh: async () => {
    try {
      const { projects } = await api<{ projects: LiveProject[] }>('/api/projects')
      set({ projects, loaded: true })
      // Forget a remembered project that no longer exists.
      const { activeId } = get()
      if (activeId && !projects.some((p) => p.id === activeId)) get().setActive(null)
    } catch (e) {
      console.warn('Could not load projects', e)
    }
  },

  create: async (p) => {
    try {
      const created = await api<LiveProject>('/api/projects', { method: 'POST', body: JSON.stringify(p) })
      set({ projects: [created, ...get().projects.filter((x) => x.id !== created.id)], selectedId: created.id })
      return created
    } catch (e) {
      useApp.getState().toast(errorText(e), 'error')
      return null
    }
  },

  update: async (id, patch) => {
    try {
      const updated = await api<LiveProject>(`/api/projects/${id}`, { method: 'PUT', body: JSON.stringify(patch) })
      set({ projects: get().projects.map((p) => (p.id === id ? updated : p)) })
      return true
    } catch (e) {
      useApp.getState().toast(errorText(e), 'error')
      return false
    }
  },

  remove: async (id) => {
    try {
      await api(`/api/projects/${id}`, { method: 'DELETE' })
      set({ projects: get().projects.filter((p) => p.id !== id), selectedId: null })
      if (get().activeId === id) get().setActive(null)
    } catch (e) {
      useApp.getState().toast(errorText(e), 'error')
    }
  }
}))

export async function projectFiles(id: string): Promise<{ folder: string | null; tree: ProjectFileNode[]; truncated: boolean }> {
  return api(`/api/projects/${id}/files`)
}

export async function projectArtifacts(id: string): Promise<ProjectArtifact[]> {
  return (await api<{ artifacts: ProjectArtifact[] }>(`/api/projects/${id}/artifacts`)).artifacts
}
