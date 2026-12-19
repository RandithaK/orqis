import { create } from 'zustand'
import { api } from '@/api/client'
import { useApp } from './app'
import { useProjects } from './projects'

/** Local image generation (ONNX Runtime + DirectML in the engine's image worker). */
export interface ImageModel {
  id: string
  name: string
  publisher: string
  description: string
  repo: string
  size_gb: number
  vram_gb: number
  width: number
  height: number
  steps: number
  max_steps: number
  guidance: number
  architecture: 'sd' | 'sdxl'
  tags: string[]
  content_note: string
  license: string
  license_url: string
  installed: boolean
  /** false until a 32-bit download has been converted to 16-bit (done automatically, once) */
  optimized: boolean
  optimizing: boolean
  download: ImageDownload | null
}

export interface ImageDownload {
  model_id: string
  received: number
  total: number
  bytes_per_s: number
  file: string
  status: 'running' | 'done' | 'error' | 'cancelled'
  error: string | null
}

export interface ImageJob {
  id: string
  model: string
  owner: string
  count: number
  index: number
  step: number
  steps: number
  prompt: string
  started_at: number
  phase?: 'loading' | 'generating' | 'optimizing'
}

export interface GalleryImage {
  id: string
  path: string
  prompt: string
  negative_prompt: string
  model: string
  model_name: string
  width: number
  height: number
  steps: number
  guidance: number
  seed: number
  load_s: number | null
  generate_s: number | null
  device: string | null
  source: string
  created_at: number
  project_id?: string | null
}

export interface ImagesStatus {
  runtime: { ready: boolean; setting_up: boolean; error: string | null; log: string[]; packages: string[]; path: string }
  models: ImageModel[]
  ready: boolean
  default_model: string | null
  active: ImageJob | null
  resident: string | null
  device: string | null
  output_folder: string
}

export interface GenerateOptions {
  prompt: string
  model?: string
  negative_prompt?: string
  width?: number
  height?: number
  steps?: number
  seed?: number | null
  count?: number
}

/** Size presets shared by the Images page and Image mode in the Workspace. */
export const SIZES = [
  { id: 'square', label: 'Square', sd: [512, 512], xl: [1024, 1024] },
  { id: 'landscape', label: 'Landscape', sd: [768, 512], xl: [1216, 832] },
  { id: 'portrait', label: 'Portrait', sd: [512, 768], xl: [832, 1216] },
  { id: 'banner', label: 'Banner', sd: [768, 384], xl: [1344, 768] }
] as const
export type SizeId = (typeof SIZES)[number]['id']

/** Pixel size of a preset for a model: SDXL-class models (native 1024) get ~1 megapixel, SD 1.5/2.x get ~0.25. */
export function sizeFor(id: SizeId, model?: { width: number } | null): { w: number; h: number } {
  const preset = SIZES.find((s) => s.id === id) ?? SIZES[0]
  const [w, h] = (model?.width ?? 512) >= 1024 ? preset.xl : preset.sd
  return { w, h }
}

const errorText = (e: unknown): string => {
  const msg = e instanceof Error ? e.message : String(e)
  return /\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg
}

interface ImagesState {
  status: ImagesStatus | null
  setupLog: string[]
  gallery: GalleryImage[]
  galleryProject: string | null
  lastError: string | null
  /** Image mode in the Workspace composer: chosen model (null = default) and size. */
  pick: { model: string | null; size: SizeId }
  setPick: (p: Partial<{ model: string | null; size: SizeId }>) => void
  refresh: () => Promise<void>
  refreshGallery: () => Promise<void>
  setup: () => Promise<void>
  download: (id: string) => Promise<void>
  cancelDownload: (id: string) => Promise<void>
  remove: (id: string) => Promise<void>
  deleteImage: (id: string) => Promise<void>
  generate: (o: GenerateOptions) => Promise<boolean>
  cancel: () => Promise<void>
  onEvent: (type: string, data: unknown) => void
}

let refreshTimer: ReturnType<typeof setTimeout> | undefined

export const useImages = create<ImagesState>((set, get) => {
  const scheduleRefresh = (): void => {
    clearTimeout(refreshTimer)
    refreshTimer = setTimeout(() => void get().refresh(), 150)
  }
  const call = async (fn: () => Promise<unknown>): Promise<boolean> => {
    try {
      await fn()
      return true
    } catch (e) {
      useApp.getState().toast(errorText(e), 'error')
      return false
    }
  }

  return {
    status: null,
    setupLog: [],
    gallery: [],
    galleryProject: null,
    lastError: null,
    pick: { model: null, size: 'square' },
    setPick: (p) => set({ pick: { ...get().pick, ...p } }),

    refresh: async () => {
      try {
        const status = await api<ImagesStatus>('/api/images')
        set({ status, setupLog: get().setupLog.length ? get().setupLog : status.runtime.log })
      } catch (e) {
        console.warn('Could not load image generation status', e)
      }
    },

    refreshGallery: async () => {
      const project = useProjects.getState().activeId
      try {
        const qs = project ? `?project=${encodeURIComponent(project)}` : ''
        const { images } = await api<{ images: GalleryImage[] }>(`/api/images/gallery${qs}`)
        set({ gallery: images, galleryProject: project })
      } catch (e) {
        console.warn('Could not load the image gallery', e)
      }
    },

    setup: async () => {
      set({ setupLog: [] })
      await call(() => api('/api/images/setup', { method: 'POST' }))
      void get().refresh()
    },
    download: async (id) => {
      await call(() => api(`/api/images/models/${id}/download`, { method: 'POST' }))
      void get().refresh()
    },
    cancelDownload: async (id) => {
      await call(() => api(`/api/images/models/${id}/download`, { method: 'DELETE' }))
    },
    remove: async (id) => {
      if (await call(() => api(`/api/images/models/${id}`, { method: 'DELETE' }))) useApp.getState().toast('Image model deleted')
      void get().refresh()
    },
    deleteImage: async (id) => {
      if (await call(() => api(`/api/images/gallery/${id}`, { method: 'DELETE' }))) {
        set({ gallery: get().gallery.filter((g) => g.id !== id) })
        useApp.getState().toast('Image deleted')
      }
    },

    generate: async (o) => {
      set({ lastError: null })
      return call(() =>
        api('/api/images/generate', {
          method: 'POST',
          body: JSON.stringify({ ...o, seed: o.seed ?? undefined, project_id: useProjects.getState().activeId })
        })
      )
    },
    cancel: async () => {
      await call(() => api('/api/images/cancel', { method: 'POST' }))
    },

    onEvent: (type, data) => {
      const d = (data ?? {}) as Record<string, unknown>
      const status = get().status
      switch (type) {
        case 'images.setup': {
          if (d.line) set({ setupLog: [...get().setupLog, String(d.line)].slice(-200) })
          if (d.status === 'done') useApp.getState().toast('Image generation is set up')
          if (d.status === 'error') useApp.getState().toast(`Image setup failed: ${String(d.error)}`, 'error')
          if (d.status !== 'running') scheduleRefresh()
          break
        }
        case 'images.download': {
          const dl = d as unknown as ImageDownload
          if (status)
            set({
              status: { ...status, models: status.models.map((m) => (m.id === dl.model_id ? { ...m, download: dl.status === 'running' ? dl : null } : m)) }
            })
          if (dl.status === 'done') useApp.getState().toast('Image model downloaded')
          if (dl.status === 'error') useApp.getState().toast(`Download failed: ${dl.error}`, 'error')
          if (dl.status !== 'running') scheduleRefresh()
          break
        }
        case 'images.optimize': {
          if (status && d.model_id)
            set({ status: { ...status, models: status.models.map((m) => (m.id === d.model_id ? { ...m, optimizing: d.status === 'running' } : m)) } })
          if (d.status === 'done') useApp.getState().toast('Image model optimized for your GPU')
          if (d.status === 'error') useApp.getState().toast(`Optimizing the image model failed: ${String(d.error)}`, 'error')
          if (d.status !== 'running') scheduleRefresh()
          break
        }
        case 'images.changed':
          scheduleRefresh()
          break
        case 'image.started':
        case 'image.progress':
          if (status) set({ status: { ...status, active: d as unknown as ImageJob } })
          break
        case 'image.created': {
          const img = d as unknown as GalleryImage
          const project = get().galleryProject
          if (!project || img.project_id === project || img.source !== 'page')
            set({ gallery: [img, ...get().gallery.filter((g) => g.id !== img.id)] })
          break
        }
        case 'image.done': {
          if (status) set({ status: { ...status, active: null } })
          if (d.status === 'error') {
            set({ lastError: String(d.error) })
            if (d.error !== 'Cancelled') useApp.getState().toast(`Image failed: ${String(d.error)}`, 'error')
          }
          scheduleRefresh()
          break
        }
      }
    }
  }
})
