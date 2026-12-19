import { create } from 'zustand'
import type { ResourceSample } from '@/api/client'
import { MODELS, modelById } from '@/data/mock'
import { clamp, jitter } from '@/lib/util'
import { liveTokensPerSecond, useChat } from './chat'
import { currentStep, useRun, vramUsed } from './run'

export const HISTORY_LEN = 90

/** `null` means the sensor isn't available on this machine (shown as "n/a"). */
export interface Metrics {
  cpu: number
  gpu: number | null
  ram: number
  vram: number | null
  gpuTemp: number | null
  cpuTemp: number | null
  gpuPower: number | null
  tokS: number
  ttftMs: number | null
  gpuProcesses: ResourceSample['gpu_processes']
}

type HistoryKey = 'cpu' | 'gpu' | 'ram' | 'vram' | 'tokS'

interface ResourceState extends Metrics {
  history: Record<HistoryKey, number[]>
  /** Demo mode: simulate metrics from the simulated run. */
  tick: () => void
  /** Live mode: one real sample from the engine. */
  ingest: (s: ResourceSample) => void
  /** Live mode: replace the history with the engine's buffer on (re)connect. */
  ingestHistory: (samples: ResourceSample[]) => void
}

const seed = (v: number, spread: number): number[] => Array.from({ length: HISTORY_LEN }, () => Math.max(0, v + jitter(spread)))
const push = (arr: number[], v: number): number[] => [...arr.slice(1 - HISTORY_LEN), v]

const fromSample = (s: ResourceSample): Pick<Metrics, 'cpu' | 'gpu' | 'ram' | 'vram' | 'gpuTemp' | 'cpuTemp' | 'gpuPower' | 'gpuProcesses'> => ({
  cpu: s.cpu_percent,
  gpu: s.gpu_util_percent,
  ram: s.ram_used_gb,
  vram: s.vram_used_gb,
  gpuTemp: s.gpu_temp_c,
  cpuTemp: s.cpu_temp_c,
  gpuPower: s.gpu_power_w,
  gpuProcesses: s.gpu_processes
})

export const useResources = create<ResourceState>((set, get) => ({
  cpu: 28,
  gpu: 82,
  ram: 21.4,
  vram: 6.8,
  gpuTemp: 71,
  cpuTemp: 58,
  gpuPower: null,
  tokS: 29,
  ttftMs: 480,
  gpuProcesses: [],
  history: {
    cpu: seed(26, 6),
    gpu: seed(78, 8),
    ram: seed(21.2, 0.3),
    vram: seed(6.8, 0.05),
    tokS: seed(28, 3)
  },

  ingest: (s) => {
    const prev = get()
    const m = fromSample(s)
    const tokS = liveTokensPerSecond()
    set({
      ...m,
      tokS,
      ttftMs: useChat.getState().lastStats?.ttft_ms ?? null,
      history: {
        cpu: push(prev.history.cpu, m.cpu),
        gpu: push(prev.history.gpu, m.gpu ?? 0),
        ram: push(prev.history.ram, m.ram),
        vram: push(prev.history.vram, m.vram ?? 0),
        tokS: push(prev.history.tokS, tokS)
      }
    })
  },

  ingestHistory: (samples) => {
    if (!samples.length) return
    const pad = (vals: number[]): number[] => [...Array(Math.max(0, HISTORY_LEN - vals.length)).fill(vals[0]), ...vals].slice(-HISTORY_LEN)
    const last = samples[samples.length - 1]
    set({
      ...fromSample(last),
      tokS: 0,
      ttftMs: null,
      history: {
        cpu: pad(samples.map((s) => s.cpu_percent)),
        gpu: pad(samples.map((s) => s.gpu_util_percent ?? 0)),
        ram: pad(samples.map((s) => s.ram_used_gb)),
        vram: pad(samples.map((s) => s.vram_used_gb ?? 0)),
        tokS: Array(HISTORY_LEN).fill(0)
      }
    })
  },

  tick: () => {
    const r = useRun.getState()
    const run = r.runs[r.activeRunId]
    const step = currentStep(run)
    const busy = run?.status === 'running' && step?.status === 'running'
    const loading = Object.values(r.residency).includes('loading')
    const streaming = r.messages.some((m) => m.target !== undefined)
    const prev = get()

    const ease = (from: number, to: number, k = 0.35): number => from + (to - from) * k
    const gpuTarget = busy || streaming ? 80 + jitter(8) : loading ? 35 + jitter(10) : 4 + jitter(3)
    const cpuTarget = busy ? 26 + jitter(6) : loading ? 45 + jitter(10) : 7 + jitter(3)
    const loadedGB = MODELS.filter((m) => r.residency[m.id] === 'loaded').reduce((s, m) => s + m.sizeGB, 0)
    const ramTarget = 14.6 + loadedGB * 0.6 + (busy ? 1.1 : 0) + jitter(0.15)
    const vram = vramUsed(r.residency) + (busy ? 0.25 : 0) + jitter(0.03)
    const model = step ? modelById(step.modelId) : undefined
    const tokS = busy && model ? model.tokS + jitter(model.tokS * 0.08) : streaming ? 60 + jitter(5) : 0

    const next: Metrics = {
      cpu: clamp(ease(prev.cpu, cpuTarget), 1, 100),
      gpu: clamp(ease(prev.gpu ?? 0, gpuTarget), 0, 100),
      ram: clamp(ease(prev.ram, ramTarget), 4, 64),
      vram: clamp(vram, 0, 24),
      gpuTemp: clamp(ease(prev.gpuTemp ?? 46, busy ? 72 + jitter(2) : 46 + jitter(1), 0.12), 30, 95),
      cpuTemp: clamp(ease(prev.cpuTemp ?? 48, busy ? 61 + jitter(2) : 48 + jitter(1), 0.12), 30, 95),
      gpuPower: null,
      gpuProcesses: [],
      tokS: Math.max(0, tokS),
      ttftMs: model ? model.ttftMs + jitter(20) : prev.ttftMs
    }
    set({
      ...next,
      history: {
        cpu: push(prev.history.cpu, next.cpu),
        gpu: push(prev.history.gpu, next.gpu ?? 0),
        ram: push(prev.history.ram, next.ram),
        vram: push(prev.history.vram, next.vram ?? 0),
        tokS: push(prev.history.tokS, next.tokS)
      }
    })
  }
}))

/** Format a nullable sensor value. */
export const fmt = (v: number | null | undefined, digits = 0, unit = ''): string => (v === null || v === undefined ? 'n/a' : `${v.toFixed(digits)}${unit}`)
