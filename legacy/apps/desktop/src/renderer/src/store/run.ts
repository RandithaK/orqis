import { create } from 'zustand'
import { agentById, genericPlan, MODELS, modelById, modelLabel, salesPlan } from '@/data/mock'
import type { LogEntry, LogLevel, Message, Residency, Run, Step, StepIcon } from '@/data/types'
import { clockTime, shortTime, uid } from '@/lib/util'
import { useApp } from './app'

/** VRAM reserved for the runtime, CUDA context and KV cache headroom. */
export const VRAM_OVERHEAD_GB = 0.4

export interface RoutingDecision {
  id: string
  runId?: string
  time: string
  step: string
  agent: string
  modelId: string
  reason: string
  candidates: { modelId: string; score: number; estSec?: number; switches?: number; own?: boolean }[]
  /** the agent's own model (adaptive routing may pick another) */
  preferred?: string
  preloaded?: boolean
  router?: string
  switchSec?: number
  evicted?: { modelId: string; why: string }[]
}

interface RunState {
  /** chat: one model answers · autonomous: agents plan and run a task · image: the prompt goes to the image model */
  mode: 'chat' | 'autonomous' | 'image'
  setMode: (m: 'chat' | 'autonomous' | 'image') => void
  modelChoice: string
  setModelChoice: (id: string) => void
  messages: Message[]
  runs: Record<string, Run>
  activeRunId: string
  residency: Record<string, Residency>
  loadTimers: Record<string, number>
  lastUsed: Record<string, number>
  logs: LogEntry[]
  decisions: RoutingDecision[]
  run: () => void
  stop: () => void
  retry: () => void
  approve: () => void
  reject: () => void
  send: (text: string, attachments: string[]) => void
  setResidency: (modelId: string, loaded: boolean) => void
  tick: (dt: number) => void
}

const TOOL_LOG: Record<StepIcon, string> = {
  folder: 'spreadsheet: read sales.csv → 18,240 rows × 9 columns, 0.4% missing',
  chart: 'python: df.groupby(["region", "month"]).revenue.sum() → 60 rows',
  code: 'python: matplotlib → sales_analysis.png (1600×900)',
  shield: 'python: recomputed YoY growth independently → +12.4% (matches)',
  file: 'report: assembled 6 pages, 3 figures → sales_report.pdf',
  search: 'fs.read: scanned 14 files in the project folder',
  brain: 'context: 6.2k tokens assembled from shared memory',
  pen: 'report: drafted 820 words'
}

const ROUTE_REASON: Record<string, string> = {
  small: 'Low-complexity extraction — fastest model with enough context',
  coding: 'Code generation and tool use — best code score within budget',
  reasoning: 'Multi-step reasoning over numeric data — highest analysis score'
}

const SALES_SUMMARY = `**Done.** Here's what the agents found in \`sales.csv\`:

### Key trends
- Revenue grew **+12.4% year-on-year** to £1.89M across April–November.
- **Online** is the fastest-growing region (+31.0%) and is now 24% of sales.
- Sales accelerate from **September to November**; November is the strongest month at £298k.
- **South** declined 4.2%, driven by fewer repeat orders.

| Region | Revenue | YoY |
|---|---|---|
| Online | £452k | +31.0% |
| North | £418k | +9.8% |
| East | £377k | +7.1% |
| West | £341k | +5.6% |
| South | £302k | −4.2% |

The Reviewer Agent re-derived the year-on-year figures independently and they match. Both files are under **Artifacts**.`

function candidatesFor(chosen: string): { modelId: string; score: number }[] {
  const base: Record<string, Record<string, number>> = {
    small: { small: 0.88, coding: 0.71, reasoning: 0.64 },
    coding: { coding: 0.91, reasoning: 0.78, small: 0.52 },
    reasoning: { reasoning: 0.93, coding: 0.69, small: 0.41 }
  }
  return Object.entries(base[chosen] ?? {})
    .map(([modelId, score]) => ({ modelId, score }))
    .sort((a, b) => b.score - a.score)
}

function chatReply(text: string): { modelId: string; reason: string; content: string } {
  const t = text.toLowerCase()
  if (/code|python|script|function|bug/.test(t))
    return {
      modelId: 'coding',
      reason: 'Code request — routed to Qwen3 4B',
      content:
        "Here's a compact way to compute monthly revenue growth with pandas:\n\n```python\nimport pandas as pd\n\ndf = pd.read_csv(\"sales.csv\", parse_dates=[\"date\"])\nmonthly = df.resample(\"MS\", on=\"date\").revenue.sum()\ngrowth = monthly.pct_change().mul(100).round(1)\nprint(growth.tail())\n```\n\nSwitch to **Autonomous** mode if you want me to run it against your project files."
    }
  if (/why|explain|compare|reason|trend|analy/.test(t))
    return {
      modelId: 'reasoning',
      reason: 'Needs multi-step reasoning — routed to Qwen3 8B',
      content:
        "Good question. A few points to weigh:\n\n1. **Seasonality** — autumn months are consistently stronger, so compare against the same months last year rather than the previous month.\n2. **Mix shift** — Online growth is partly cannibalising the South region's walk-in sales.\n3. **Outliers** — the £48k Q2 bulk order inflates June; excluding it lowers the YoY figure to +10.9%.\n\nWant me to turn this into a short brief?"
    }
  return {
    modelId: 'small',
    reason: 'Short conversational reply — routed to Qwen3 1.7B',
    content:
      "Sure. I can chat here, or switch to **Autonomous** mode and I'll plan the work, pick agents and models, and run it step by step on your machine. Everything stays local."
  }
}

function initialState(): Pick<RunState, 'messages' | 'runs' | 'activeRunId' | 'residency' | 'logs' | 'decisions' | 'lastUsed'> {
  const steps = salesPlan()
  steps[0] = { ...steps[0], status: 'done', progress: 100, durationSec: 8, tokens: 2140 }
  steps[1] = { ...steps[1], status: 'running', progress: 42, tokens: 3860 }
  const run: Run = {
    id: 'r1',
    title: 'Sales Analysis & Report',
    prompt: 'Analyse my sales.csv file, identify key trends, create visualisations and generate a PDF report.',
    steps,
    status: 'running',
    elapsed: 134,
    artifacts: [],
    startedAt: '10:24 AM'
  }
  const log = (time: string, level: LogLevel, source: string, msg: string): LogEntry => ({ id: uid('log'), time, level, source, msg })
  return {
    runs: { r1: run },
    activeRunId: 'r1',
    messages: [
      { id: 'm1', role: 'user', content: run.prompt, time: '10:24 AM', attachments: ['sales.csv'] },
      { id: 'm2', role: 'assistant', content: "I'll break this down and run it with multiple agents.", time: '10:24 AM', runId: 'r1' }
    ],
    residency: { small: 'on-demand', coding: 'on-demand', reasoning: 'loaded' },
    lastUsed: { small: 10, reasoning: 20, coding: 0 },
    logs: [
      log('10:24:01', 'info', 'Planner', 'Decomposed request into 5 steps across 5 agents'),
      log('10:24:01', 'route', 'Router', 'Read & Inspect Data → Qwen3 1.7B: low-complexity extraction'),
      log('10:24:05', 'tool', 'Data Agent', TOOL_LOG.folder),
      log('10:24:09', 'ok', 'Data Agent', 'Read & Inspect Data completed in 8s'),
      log('10:24:09', 'warn', 'Residency', 'Evicted Qwen3 1.7B (2.6 GB): Qwen3 8B needs the room and Qwen3 1.7B is not used again'),
      log('10:24:13', 'route', 'Router', 'Analyse Trends → Qwen3 8B: multi-step reasoning, loaded in 4.3s')
    ],
    decisions: [
      { id: 'd1', time: '10:24:01', step: 'Read & Inspect Data', agent: 'Data Agent', modelId: 'small', reason: ROUTE_REASON.small, candidates: candidatesFor('small') },
      {
        id: 'd2', time: '10:24:13', step: 'Analyse Trends', agent: 'Analysis Agent', modelId: 'reasoning', reason: ROUTE_REASON.reasoning, candidates: candidatesFor('reasoning'), switchSec: 4.3,
        evicted: [{ modelId: 'small', why: 'Not needed again in this workflow' }]
      }
    ]
  }
}

const vramUsed = (residency: Record<string, Residency>): number =>
  VRAM_OVERHEAD_GB + MODELS.filter((m) => residency[m.id] === 'loaded' || residency[m.id] === 'loading').reduce((s, m) => s + m.memGB, 0)

// Live runs are handled in liveRuns.ts; loaded lazily because it imports this store.
const live = (): Promise<typeof import('./liveRuns')> => import('./liveRuns')

export const useRun = create<RunState>((set, get) => ({
  ...initialState(),
  mode: 'autonomous',
  setMode: (mode) => set({ mode }),
  modelChoice: 'auto',
  setModelChoice: (modelChoice) => set({ modelChoice }),
  loadTimers: {},

  run: () => {
    const s = get()
    const r = s.runs[s.activeRunId]
    if (!r) return
    if (r.live) {
      if (r.status === 'stopped' || r.status === 'failed') void live().then((m) => m.retryRun(r.id))
      else if (r.status === 'done') void live().then((m) => m.startRun(r.prompt))
      return
    }
    if (r.status === 'stopped') return get().retry()
    if (r.status !== 'done') return
    const fresh: Run = {
      ...r,
      steps: r.steps.map((st) => ({ ...st, status: 'pending', progress: 0, tokens: 0, durationSec: undefined, approval: st.produces?.kind === 'pdf' || st.produces?.kind === 'md' ? true : st.approval })),
      status: 'running',
      elapsed: 0,
      artifacts: []
    }
    set({ runs: { ...s.runs, [r.id]: fresh } })
    pushLog('info', 'Orchestrator', `Re-running "${r.title}" from the start`)
  },

  stop: () => {
    const s = get()
    const r = s.runs[s.activeRunId]
    if (r?.live) return void live().then((m) => m.stopRun(r.id))
    if (!r || r.status === 'done' || r.status === 'stopped') return
    const steps = r.steps.map((st) => (['running', 'loading', 'awaiting'].includes(st.status) ? { ...st, status: 'cancelled' as const } : st))
    set({ runs: { ...s.runs, [r.id]: { ...r, steps, status: 'stopped' } } })
    pushLog('warn', 'Orchestrator', 'Run stopped by user — partial results kept in shared context')
  },

  retry: () => {
    const s = get()
    const r = s.runs[s.activeRunId]
    if (r?.live) return void live().then((m) => m.retryRun(r.id))
    if (!r || r.status !== 'stopped') return
    const steps = r.steps.map((st) => (st.status === 'cancelled' ? { ...st, status: 'pending' as const, progress: 0, tokens: 0 } : st))
    set({ runs: { ...s.runs, [r.id]: { ...r, steps, status: 'running' } } })
    pushLog('info', 'Orchestrator', 'Retrying from the last incomplete step')
  },

  approve: () => {
    const s = get()
    const r = s.runs[s.activeRunId]
    const waiting = r?.steps.find((st) => st.status === 'awaiting')
    if (r?.live) return void (waiting && live().then((m) => m.answerCheckpoint(r.id, waiting.id, true)))
    if (!r || r.status !== 'awaiting') return
    const steps = r.steps.map((st) => (st.status === 'awaiting' ? { ...st, status: 'pending' as const, approval: false } : st))
    set({ runs: { ...s.runs, [r.id]: { ...r, steps, status: 'running' } } })
    pushLog('ok', 'You', 'Approved checkpoint — continuing')
  },

  reject: () => {
    const r = get().runs[get().activeRunId]
    const waiting = r?.steps.find((st) => st.status === 'awaiting')
    if (r?.live) return void (waiting && live().then((m) => m.answerCheckpoint(r.id, waiting.id, false)))
    pushLog('warn', 'You', 'Rejected checkpoint')
    get().stop()
  },

  send: (text, attachments) => {
    const s = get()
    const time = shortTime()
    const user: Message = { id: uid('m'), role: 'user', content: text, time, attachments }
    if (s.mode === 'chat') {
      const reply = chatReply(text)
      const modelId = s.modelChoice === 'auto' ? reply.modelId : s.modelChoice
      const reason = s.modelChoice === 'auto' ? reply.reason : `Manually selected ${modelLabel(modelId)}`
      const assistant: Message = { id: uid('m'), role: 'assistant', content: '', target: reply.content, time, routedTo: { modelId, reason } }
      set({ messages: [...s.messages, user, assistant] })
      pushLog('route', 'Router', `Chat → ${modelLabel(modelId)}: ${reason}`)
      return
    }
    const runId = uid('run')
    const steps = genericPlan(text).map((st) => (s.modelChoice === 'auto' ? st : { ...st, modelId: s.modelChoice }))
    const title = text.length > 48 ? text.slice(0, 46).trimEnd() + '…' : text
    const run: Run = { id: runId, title, prompt: text, steps, status: 'running', elapsed: 0, artifacts: [], startedAt: time }
    const agents = new Set(steps.map((st) => st.agentId)).size
    const assistant: Message = {
      id: uid('m'),
      role: 'assistant',
      content: '',
      target: `I'll break this into ${steps.length} steps and run them with ${agents} agents.`,
      time,
      runId
    }
    set({ messages: [...s.messages, user, assistant], runs: { ...s.runs, [runId]: run }, activeRunId: runId })
    pushLog('info', 'Planner', `Decomposed request into ${steps.length} steps across ${agents} agents`)
  },

  setResidency: (modelId, loaded) => {
    const s = get()
    if (loaded) {
      set({ residency: { ...s.residency, [modelId]: 'loading' }, loadTimers: { ...s.loadTimers, [modelId]: modelById(modelId).loadSec } })
      pushLog('info', 'Residency', `Manually loading ${modelLabel(modelId)}`)
    } else {
      set({ residency: { ...s.residency, [modelId]: 'on-demand' } })
      pushLog('info', 'Residency', `Manually unloaded ${modelLabel(modelId)}`)
    }
  },

  tick: (dt) => {
    const s = get()
    const settings = useApp.getState().settings
    const residency = { ...s.residency }
    const loadTimers = { ...s.loadTimers }
    const lastUsed = { ...s.lastUsed }
    const logs: LogEntry[] = []
    const decisions: RoutingDecision[] = []
    const newMessages: Message[] = []
    const log = (level: LogLevel, source: string, msg: string): void => {
      logs.push({ id: uid('log'), time: clockTime(), level, source, msg })
    }

    // Model loading timers
    for (const id of Object.keys(loadTimers)) {
      loadTimers[id] -= dt
      if (loadTimers[id] <= 0) {
        delete loadTimers[id]
        residency[id] = 'loaded'
      }
    }

    let runs = s.runs
    const r0 = s.runs[s.activeRunId]
    if (r0 && r0.status === 'running' && !r0.live) {
      const run: Run = { ...r0, steps: r0.steps.map((st) => ({ ...st })), artifacts: [...r0.artifacts] }
      run.elapsed += dt
      const agentName = (id: string): string => agentById(id, useApp.getState().agents)?.name ?? id

      let current = run.steps.find((st) => st.status === 'running' || st.status === 'loading')
      if (!current) {
        const next = run.steps.find((st) => st.status === 'pending' && st.dependsOn.every((d) => run.steps.find((x) => x.id === d)?.status === 'done'))
        if (next) {
          if (next.approval && settings.approvals) {
            next.status = 'awaiting'
            run.status = 'awaiting'
            log('warn', 'Checkpoint', `"${next.short}" writes files — waiting for your approval`)
          } else if (residency[next.modelId] === 'loaded') {
            next.status = 'running'
            lastUsed[next.modelId] = run.elapsed
            log('route', 'Router', `${next.short} → ${modelLabel(next.modelId)}: ${ROUTE_REASON[next.modelId] ?? 'manual selection'} (already resident)`)
            decisions.push({ id: uid('d'), time: clockTime(), step: next.short, agent: agentName(next.agentId), modelId: next.modelId, reason: ROUTE_REASON[next.modelId] ?? 'Manual selection', candidates: candidatesFor(next.modelId) })
          } else if (residency[next.modelId] === 'loading') {
            next.status = 'loading'
          } else {
            // Need to load the model — evict until it fits.
            const need = modelById(next.modelId)
            const evicted: { modelId: string; why: string }[] = []
            const remaining = run.steps.filter((st) => st.status === 'pending' && st.id !== next.id)
            while (vramUsed(residency) + need.memGB > settings.vramLimit) {
              const loaded = MODELS.filter((m) => residency[m.id] === 'loaded' && m.id !== need.id)
              if (!loaded.length) break
              let victim = loaded[0]
              let why = ''
              if (settings.residencyPolicy === 'workflow') {
                const nextUse = (id: string): number => {
                  const i = remaining.findIndex((st) => st.modelId === id)
                  return i === -1 ? Infinity : i
                }
                victim = loaded.reduce((a, b) => (nextUse(b.id) > nextUse(a.id) ? b : a))
                const nu = nextUse(victim.id)
                why = nu === Infinity ? 'Not needed again in this workflow' : `Next needed ${nu + 1} step${nu ? 's' : ''} later — furthest next use`
              } else if (settings.residencyPolicy === 'lru') {
                victim = loaded.reduce((a, b) => ((lastUsed[b.id] ?? 0) < (lastUsed[a.id] ?? 0) ? b : a))
                why = 'Least recently used'
              } else {
                why = 'Static policy unloads models in fixed order'
              }
              residency[victim.id] = 'on-demand'
              evicted.push({ modelId: victim.id, why })
              log('warn', 'Residency', `Evicted ${modelLabel(victim.id)} (${victim.memGB} GB): ${why}`)
            }
            residency[need.id] = 'loading'
            loadTimers[need.id] = need.loadSec
            next.status = 'loading'
            log('info', 'Residency', `Loading ${modelLabel(need.id)} for "${next.short}" (≈${need.loadSec}s)`)
            decisions.push({
              id: uid('d'), time: clockTime(), step: next.short, agent: agentName(next.agentId), modelId: need.id, reason: ROUTE_REASON[need.id] ?? 'Manual selection', candidates: candidatesFor(need.id), switchSec: need.loadSec, evicted
            })
          }
        } else if (run.steps.every((st) => st.status === 'done')) {
          run.status = 'done'
          const total = run.steps.reduce((a, st) => a + st.tokens, 0)
          log('ok', 'Orchestrator', `Run complete — ${run.steps.length} steps, ${total.toLocaleString()} tokens, ${Math.round(run.elapsed)}s`)
          newMessages.push({
            id: uid('m'),
            role: 'assistant',
            content: '',
            target: run.id === 'r1' ? SALES_SUMMARY : `**Done.** I finished all ${run.steps.length} steps for “${run.title}”. ${run.artifacts.length ? 'Generated files are listed under **Artifacts**.' : 'Nothing needed to be written to disk.'}`,
            time: shortTime()
          })
        }
      }

      current = run.steps.find((st) => st.status === 'running' || st.status === 'loading')
      if (current?.status === 'loading' && residency[current.modelId] === 'loaded') {
        current.status = 'running'
        lastUsed[current.modelId] = run.elapsed
        log('route', 'Router', `${current.short} → ${modelLabel(current.modelId)} loaded and running`)
      } else if (current?.status === 'running') {
        const before = current.progress
        current.progress = Math.min(100, current.progress + (dt / current.workSec) * 100)
        current.tokens += Math.round(modelById(current.modelId).tokS * dt * 0.7)
        lastUsed[current.modelId] = run.elapsed
        if (before < 50 && current.progress >= 50) log('tool', agentName(current.agentId), TOOL_LOG[current.icon])
        if (current.progress >= 100) {
          current.status = 'done'
          current.durationSec = Math.max(1, Math.round(current.workSec))
          log('ok', agentName(current.agentId), `${current.short} completed in ${current.durationSec}s`)
          if (current.produces) {
            run.artifacts.push(current.produces)
            log('ok', 'Artifacts', `Saved ${current.produces.name} (${current.produces.size})`)
          }
        }
      }
      runs = { ...s.runs, [run.id]: run }
    }

    // Stream assistant messages
    let messages = s.messages
    if (messages.some((m) => m.target !== undefined) || newMessages.length) {
      messages = [...messages, ...newMessages].map((m) => {
        if (m.target === undefined) return m
        const content = m.target.slice(0, m.content.length + Math.ceil(170 * dt))
        return content.length >= m.target.length ? { ...m, content: m.target, target: undefined } : { ...m, content }
      })
    }

    set({
      runs,
      residency,
      loadTimers,
      lastUsed,
      messages,
      logs: logs.length ? [...s.logs, ...logs].slice(-300) : s.logs,
      decisions: decisions.length ? [...s.decisions, ...decisions] : s.decisions
    })
  }
}))

function pushLog(level: LogLevel, source: string, msg: string): void {
  const s = useRun.getState()
  useRun.setState({ logs: [...s.logs, { id: uid('log'), time: clockTime(), level, source, msg }].slice(-300) })
}

export const useActiveRun = (): Run | undefined => useRun((s) => s.runs[s.activeRunId])

export const currentStep = (run?: Run): Step | undefined =>
  run?.steps.find((st) => ['running', 'loading', 'awaiting'].includes(st.status))

export { vramUsed }
