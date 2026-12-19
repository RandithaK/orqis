/** Client for the local Orqis engine: REST for commands, one WebSocket for live events. */

export const BACKEND_URL = window.orqis?.backendUrl ?? 'http://127.0.0.1:8765'
const WS_URL = BACKEND_URL.replace(/^http/, 'ws') + '/ws'

export interface GpuInfo {
  name: string
  vram_total_gb: number
  driver: string | null
}

export interface SystemInfo {
  os: string
  cpu_name: string
  cpu_cores: number | null
  cpu_threads: number | null
  ram_total_gb: number
  gpu: GpuInfo | null
  budgets: { vram_gb: number; ram_gb: number }
  sample_interval_s: number
}

export interface ResourceSample {
  ts: number
  cpu_percent: number
  ram_used_gb: number
  ram_total_gb: number
  gpu_util_percent: number | null
  vram_used_gb: number | null
  vram_total_gb: number | null
  gpu_temp_c: number | null
  gpu_power_w: number | null
  cpu_temp_c: number | null
  gpu_processes: { pid: number; name: string | null; vram_mb: number | null }[]
}

export type EngineEvent =
  | { type: 'hello'; data: { version: string; system: SystemInfo; history: ResourceSample[] } }
  | { type: 'resources.sample'; ts: number; data: ResourceSample }
  | { type: `model${string}` | `chat.${string}` | `tool${string}` | `approval.${string}` | `run.${string}` | `step.${string}` | `route.${string}` | `agents.${string}` | `projects.${string}` | `settings.${string}` | `image.${string}` | `images.${string}`; ts: number; data: unknown }

export async function api<T>(path: string, init: RequestInit = {}): Promise<T> {
  const method = (init.method ?? 'GET').toUpperCase()
  const headers = new Headers(init.headers)
  // Required by the engine for state-changing requests (blocks cross-site requests from web pages).
  if (method !== 'GET') headers.set('X-Orqis-Client', 'studio')
  if (init.body && !headers.has('Content-Type')) headers.set('Content-Type', 'application/json')
  const res = await fetch(BACKEND_URL + path, { ...init, headers })
  if (!res.ok) throw new Error(`${method} ${path} failed: ${res.status} ${await res.text()}`)
  return (await res.json()) as T
}

/**
 * Keep a WebSocket open to the engine, reconnecting with backoff (1s → 10s).
 * Returns a function that closes the connection for good.
 */
export function connectEvents(handlers: { onOpen?: () => void; onClose?: () => void; onEvent: (e: EngineEvent) => void }): () => void {
  let ws: WebSocket | null = null
  let retry: ReturnType<typeof setTimeout> | undefined
  let watchdog: ReturnType<typeof setTimeout> | undefined
  let delay = 1000
  let stopped = false

  const open = (): void => {
    if (stopped) return
    const socket = new WebSocket(WS_URL)
    ws = socket
    const reconnect = (): void => {
      if (stopped) return
      handlers.onClose?.()
      retry = setTimeout(open, delay)
      delay = Math.min(10_000, delay * 2)
    }
    watchdog = setTimeout(() => {
      socket.onclose = null
      socket.close()
      reconnect()
    }, 8000)
    socket.onopen = () => {
      if (stopped || ws !== socket) return
      delay = 1000
      handlers.onOpen?.()
    }
    socket.onmessage = (msg) => {
      if (stopped || ws !== socket) return
      clearTimeout(watchdog)
      try {
        handlers.onEvent(JSON.parse(msg.data as string) as EngineEvent)
      } catch (err) {
        console.error('Bad engine event', err)
      }
    }
    socket.onclose = () => { if (stopped || ws !== socket) return; clearTimeout(watchdog); reconnect() }
  }
  open()

  return () => {
    stopped = true
    clearTimeout(retry)
    clearTimeout(watchdog)
    ws?.close()
  }
}
