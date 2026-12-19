import { create } from 'zustand'
import { api } from '@/api/client'
import { useApp } from './app'

export type LiveModelState = 'not-installed' | 'downloading' | 'on-demand' | 'loading' | 'loaded' | 'unloading' | 'error'

export interface DownloadInfo {
  key: string
  file: string
  received: number
  total: number | null
  bytes_per_s: number
  status: 'running' | 'done' | 'error' | 'cancelled'
  error: string | null
}

export interface ModelProfile {
  load_s: number
  vram_gb: number | null
  ttft_ms: number | null
  tok_s: number | null
  prompt_tok_s: number | null
  ctx: number
  runtime_build: string | null
  measured_at: number
}

export interface LiveModel {
  id: string
  name: string
  file: string
  configured: boolean
  installed: boolean
  state: LiveModelState
  error: string | null
  size_gb: number | null
  ctx: number
  caps: string[]
  params: string | null
  quant: string | null
  architecture: string | null
  ctx_train: number | null
  layers: number | null
  kv_values_per_token: number | null
  overrides: { ctx?: number; gpu_layers?: number }
  source: { repo: string; file: string } | null
  vram_gb: number | null
  vram_source: 'measured' | 'estimated' | null
  profile: ModelProfile | null
  profiling: boolean
  download: DownloadInfo | null
}

export interface RuntimeInfo {
  provider: string
  available: boolean
  detail: string
  version: string | null
  build: string | null
  kv_cache_type: string
  vram_overhead_gb: number
  default_gpu_layers: number
}

export interface CatalogModel {
  id: string
  name: string
  publisher: string
  params: string
  quant: string
  repo: string
  file: string
  size_gb: number
  ctx: number
  caps: string[]
  installed: boolean
  download: DownloadInfo | null
}

export interface StorageInfo {
  directory: string
  files: { file: string; size_gb: number; model_id: string | null; partial: boolean }[]
  used_gb: number
  disk_free_gb: number
  disk_total_gb: number
}

interface ModelsState {
  models: LiveModel[]
  runtime: RuntimeInfo | null
  budgetGb: number
  committedGb: number
  catalog: CatalogModel[]
  storage: StorageInfo | null
  pending: Record<string, 'load' | 'unload' | undefined>
  refresh: () => Promise<void>
  refreshCatalog: () => Promise<void>
  refreshStorage: () => Promise<void>
  load: (id: string) => Promise<void>
  unload: (id: string) => Promise<void>
  profile: (id: string) => Promise<void>
  configure: (id: string, cfg: { ctx?: number; gpu_layers?: number }) => Promise<void>
  download: (id: string) => Promise<void>
  downloadCatalog: (id: string) => Promise<void>
  cancelDownload: (key: string) => Promise<void>
  importFile: (path: string) => Promise<void>
  onEvent: (type: string, data: unknown) => void
}

const toastError = (e: unknown): void => {
  const msg = e instanceof Error ? e.message : String(e)
  // API errors look like "POST /api/... failed: 409 {"detail":"..."}": show just the detail.
  const detail = /\{"detail":"(.*)"\}$/s.exec(msg)?.[1]?.replace(/\\n/g, ' ').replace(/\\"/g, '"')
  useApp.getState().toast(detail ?? msg, 'error')
}

let refreshTimer: ReturnType<typeof setTimeout> | undefined

export const useModels = create<ModelsState>((set, get) => {
  const patchModel = (id: string, patch: Partial<LiveModel>): void =>
    set({ models: get().models.map((m) => (m.id === id ? { ...m, ...patch } : m)) })
  const setPending = (id: string, op?: 'load' | 'unload'): void => set({ pending: { ...get().pending, [id]: op } })
  const scheduleRefresh = (): void => {
    clearTimeout(refreshTimer)
    refreshTimer = setTimeout(() => void get().refresh(), 150)
  }

  return {
    models: [],
    runtime: null,
    budgetGb: 8,
    committedGb: 0,
    catalog: [],
    storage: null,
    pending: {},

    refresh: async () => {
      try {
        const r = await api<{ models: LiveModel[]; runtime: RuntimeInfo; budget_gb: number; committed_gb: number }>('/api/models')
        set({ models: r.models, runtime: r.runtime, budgetGb: r.budget_gb, committedGb: r.committed_gb })
      } catch (e) {
        console.warn('Could not load models', e)
      }
    },
    refreshCatalog: async () => {
      try {
        set({ catalog: (await api<{ models: CatalogModel[] }>('/api/catalog')).models })
      } catch (e) {
        console.warn('Could not load catalog', e)
      }
    },
    refreshStorage: async () => {
      try {
        set({ storage: await api<StorageInfo>('/api/storage') })
      } catch (e) {
        console.warn('Could not load storage', e)
      }
    },

    load: async (id) => {
      setPending(id, 'load')
      try {
        const r = await api<{ load_s: number }>(`/api/models/${id}/load`, { method: 'POST' })
        useApp.getState().toast(`${get().models.find((m) => m.id === id)?.name ?? id} loaded in ${r.load_s.toFixed(1)}s`)
      } catch (e) {
        toastError(e)
      } finally {
        setPending(id)
        void get().refresh()
      }
    },
    unload: async (id) => {
      setPending(id, 'unload')
      try {
        await api(`/api/models/${id}/unload`, { method: 'POST' })
      } catch (e) {
        toastError(e)
      } finally {
        setPending(id)
        void get().refresh()
      }
    },
    profile: async (id) => {
      try {
        patchModel(id, { profiling: true })
        await api(`/api/models/${id}/profile`, { method: 'POST' })
      } catch (e) {
        patchModel(id, { profiling: false })
        toastError(e)
      }
    },
    configure: async (id, cfg) => {
      try {
        const m = await api<LiveModel>(`/api/models/${id}/config`, { method: 'PUT', body: JSON.stringify(cfg) })
        patchModel(id, m)
        useApp.getState().toast(`${m.name} will use ${m.ctx.toLocaleString()} tokens of context next time it loads`)
      } catch (e) {
        toastError(e)
      }
    },
    download: async (id) => {
      try {
        await api(`/api/models/${id}/download`, { method: 'POST' })
      } catch (e) {
        toastError(e)
      }
    },
    downloadCatalog: async (id) => {
      try {
        await api(`/api/catalog/${id}/download`, { method: 'POST' })
      } catch (e) {
        toastError(e)
      }
    },
    cancelDownload: async (key) => {
      try {
        await api(`/api/downloads/${encodeURIComponent(key)}`, { method: 'DELETE' })
      } catch (e) {
        toastError(e)
      }
    },
    importFile: async (path) => {
      try {
        const m = await api<LiveModel>('/api/models/import', { method: 'POST', body: JSON.stringify({ path }) })
        useApp.getState().toast(`Imported ${m.name}. Profile it so Orqis knows what it costs.`)
        void get().refresh()
        void get().refreshStorage()
      } catch (e) {
        toastError(e)
      }
    },

    onEvent: (type, data) => {
      const d = data as Record<string, unknown>
      switch (type) {
        case 'model.state':
          patchModel(d.id as string, { state: d.state as LiveModelState, error: (d.error as string) ?? null })
          scheduleRefresh() // VRAM commitments change with state
          break
        case 'models.changed':
          scheduleRefresh()
          void get().refreshStorage()
          void get().refreshCatalog()
          break
        case 'model.evicted': {
          const name = get().models.find((m) => m.id === d.id)?.name ?? String(d.id)
          useApp.getState().toast(`${name} was unloaded: ${d.reason as string}`, 'error')
          scheduleRefresh()
          break
        }
        case 'model.profiling':
          patchModel(d.id as string, { profiling: Boolean(d.active) })
          break
        case 'model.profile':
          if (d.error) toastError(`Profiling failed: ${d.error as string}`)
          else {
            const p = d.profile as ModelProfile
            useApp.getState().toast(`Profiled: ${p.tok_s ?? '?'} tok/s, ${p.ttft_ms ?? '?'} ms first token, ${p.vram_gb ?? '?'} GB VRAM`)
          }
          scheduleRefresh()
          break
        case 'model.download': {
          const st = d as unknown as DownloadInfo
          const running = st.status === 'running' ? st : null
          if (st.key.startsWith('catalog:')) {
            const cid = st.key.slice('catalog:'.length)
            set({ catalog: get().catalog.map((c) => (c.id === cid ? { ...c, download: running } : c)) })
          } else patchModel(st.key, { download: running })
          if (st.status === 'error') toastError(`Download of ${st.file} failed: ${st.error}`)
          if (st.status === 'done') useApp.getState().toast(`${st.file} downloaded`)
          break
        }
      }
    }
  }
})

export const liveModelLabel = (m: Pick<LiveModel, 'name' | 'params'>): string => (m.params && !m.name.includes(m.params) ? `${m.name} (${m.params})` : m.name)
