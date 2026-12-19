import { create } from 'zustand'
import { api } from '@/api/client'
import { useApp } from './app'

/** Engine settings from `/api/settings`: saved in `.orqis/settings.json` on top of configs/*.yaml. */
export interface EngineSettings {
  vram_budget_gb: number
  vram_ceiling_gb: number | null
  ram_budget_gb: number
  threads: number
  batch_size: number
  gpu_layers: number
  flash_attn: boolean
  provider: string
  restart_required: boolean
  customised: string[]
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

export type SettingsPatch = Partial<Pick<EngineSettings, 'vram_budget_gb' | 'ram_budget_gb' | 'threads' | 'batch_size' | 'gpu_layers' | 'flash_attn'>>

interface EngineSettingsState {
  settings: EngineSettings | null
  runtime: RuntimeInfo | null
  refresh: () => Promise<void>
  refreshRuntime: () => Promise<RuntimeInfo | null>
  update: (patch: SettingsPatch) => Promise<void>
  ingest: (s: EngineSettings) => void
}

const errorText = (e: unknown): string => {
  const msg = e instanceof Error ? e.message : String(e)
  return /\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg
}

let pending: ReturnType<typeof setTimeout> | undefined
let queued: SettingsPatch = {}

export const useEngineSettings = create<EngineSettingsState>((set, get) => ({
  settings: null,
  runtime: null,
  refresh: async () => {
    try {
      get().ingest(await api<EngineSettings>('/api/settings'))
    } catch (e) {
      console.warn('Could not load engine settings', e)
    }
    void get().refreshRuntime()
  },
  refreshRuntime: async () => {
    try {
      const runtime = await api<RuntimeInfo>('/api/runtime')
      set({ runtime })
      return runtime
    } catch {
      return null
    }
  },
  /** Applies at once in the UI; sliders send one request after the value settles. */
  update: async (patch) => {
    const cur = get().settings
    if (cur) set({ settings: { ...cur, ...patch } })
    queued = { ...queued, ...patch }
    clearTimeout(pending)
    pending = setTimeout(async () => {
      const body = queued
      queued = {}
      try {
        get().ingest(await api<EngineSettings>('/api/settings', { method: 'PUT', body: JSON.stringify(body) }))
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
        void get().refresh()
      }
    }, 350)
  },
  ingest: (settings) => {
    set({ settings })
    // Other pages read the budgets from the app store.
    useApp.getState().updateSettings({ vramLimit: settings.vram_budget_gb, ramLimit: settings.ram_budget_gb })
  }
}))
