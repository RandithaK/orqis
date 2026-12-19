/**
 * Live multi-agent runs: turns engine events into the run store (`useRun`) the Workspace,
 * Live Execution panel and Orchestration page already render. Demo runs keep using the
 * simulation; runs with `live: true` are driven only by these events.
 */
import { api } from '@/api/client'
import type { Artifact, LogLevel, RouteEstimate, Run, RunStatus, Step, StepIcon, StepStatus, StepToolCall } from '@/data/types'
import { shortTime, uid } from '@/lib/util'
import { useApp } from './app'
import { useModels } from './models'
import { useProjects } from './projects'
import { useRun, type RoutingDecision } from './run'

interface WireStep {
  id: string
  title: string
  short: string
  agent: string
  instructions: string
  depends_on: string[]
  checkpoint: boolean
  status: StepStatus
  model_id: string | null
  output: string
  tool_calls: StepToolCall[]
  files: string[]
  files_abs: string[]
  error: string | null
  warning: string | null
  tokens: number
  started_at: number | null
  finished_at: number | null
}

export interface WireRun {
  id: string
  conversation_id: string
  message_id: string
  prompt: string
  title: string
  steps: WireStep[]
  status: RunStatus
  approvals: boolean
  error: string | null
  final: string
  plan_s: number | null
  estimate?: RouteEstimate | Record<string, never>
  routes?: Record<string, unknown>[]
  created_at: number
  finished_at: number | null
}

const ICONS: Record<string, StepIcon> = { data: 'folder', analysis: 'chart', coding: 'code', reviewer: 'shield', writing: 'file', planner: 'brain' }

const kindOf = (name: string): Artifact['kind'] => (/\.(png|jpe?g|svg|gif|webp)$/i.test(name) ? 'chart' : /\.pdf$/i.test(name) ? 'pdf' : /\.(csv|tsv|xlsx)$/i.test(name) ? 'csv' : 'md')

function toStep(s: WireStep): Step {
  const agentModel = useApp.getState().agents.find((a) => a.id === s.agent)?.modelId
  const model = useModels.getState().models.find((m) => m.id === (s.model_id ?? agentModel))
  return {
    id: s.id,
    title: s.title,
    short: s.short,
    agentId: s.agent,
    modelId: s.model_id ?? agentModel ?? 'coding',
    icon: ICONS[s.agent] ?? 'pen',
    dependsOn: s.depends_on,
    status: s.status,
    progress: s.status === 'done' ? 100 : 0,
    workSec: 0,
    durationSec: s.started_at && s.finished_at ? Math.max(1, Math.round(s.finished_at - s.started_at)) : undefined,
    tokens: s.tokens,
    tokenBudget: model?.ctx ?? 8192,
    approval: s.checkpoint,
    output: s.output,
    toolCalls: s.tool_calls,
    files: s.files,
    filesAbs: s.files_abs,
    error: s.error,
    warning: s.warning,
    startedAt: s.started_at ?? undefined,
    finishedAt: s.finished_at ?? undefined
  }
}

function artifactsOf(steps: Step[]): Artifact[] {
  const out: Artifact[] = []
  for (const s of steps)
    (s.filesAbs ?? []).forEach((path, i) => {
      if (out.some((a) => a.path === path)) return
      const name = s.files?.[i] ?? path.split(/[\\/]/).pop() ?? path
      out.push({ id: path, name, kind: kindOf(name), size: '', path })
    })
  return out
}

export function toRun(w: WireRun): Run {
  const steps = w.steps.map(toStep)
  return {
    id: w.id,
    title: w.title,
    prompt: w.prompt,
    steps,
    status: w.status,
    elapsed: ((w.finished_at ?? Date.now() / 1000) - w.created_at),
    artifacts: artifactsOf(steps),
    startedAt: new Date(w.created_at * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }),
    live: true,
    conversationId: w.conversation_id,
    messageId: w.message_id,
    error: w.error,
    final: w.final,
    createdTs: w.created_at,
    finishedTs: w.finished_at,
    planSec: w.plan_s,
    estimate: w.estimate && 'plan' in w.estimate ? (w.estimate as RouteEstimate) : null
  }
}

const putRun = (run: Run): void => {
  const s = useRun.getState()
  useRun.setState({ runs: { ...s.runs, [run.id]: run } })
}

const patchStep = (runId: string, stepId: string, fn: (s: Step) => Partial<Step>): void => {
  const s = useRun.getState()
  const run = s.runs[runId]
  if (!run) return
  const steps = run.steps.map((st) => (st.id === stepId ? { ...st, ...fn(st) } : st))
  useRun.setState({ runs: { ...s.runs, [runId]: { ...run, steps, artifacts: artifactsOf(steps) } } })
}

const finalMessageId = (runId: string): string => `final-${runId}`

/** Put the final answer (or failure) after the run's plan in the thread, once. */
function syncFinal(run: Run): void {
  const s = useRun.getState()
  const id = finalMessageId(run.id)
  const text =
    run.status === 'done'
      ? run.final || '(The run finished without a written answer.)'
      : run.status === 'failed'
        ? `**The run failed.** ${run.error ?? ''}\n\nUse **Retry** to continue from the step that failed.`
        : run.status === 'stopped'
          ? 'Stopped. Finished steps are kept; use **Retry** to continue.'
          : null
  const rest = s.messages.filter((m) => m.id !== id)
  if (text === null) {
    if (rest.length !== s.messages.length) useRun.setState({ messages: rest })
    return
  }
  const time = run.finishedTs ? new Date(run.finishedTs * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }) : shortTime()
  useRun.setState({ messages: [...rest, { id, role: 'assistant', content: text, time }] })
}

const LEVELS: Record<string, LogLevel> = { info: 'info', route: 'route', tool: 'tool', warn: 'warn', error: 'error', ok: 'ok' }

/** A route.decided payload (live event or stored with the run) as the UI shows it. */
function toDecision(d: Record<string, unknown>): RoutingDecision {
  return {
    id: d.id as string,
    runId: d.run_id as string | undefined,
    time: d.time as string,
    step: d.step as string,
    agent: d.agent as string,
    modelId: d.model_id as string,
    reason: d.reason as string,
    candidates: ((d.candidates as { model_id: string; score: number; est_s?: number; switches?: number; own?: boolean }[]) ?? []).map((c) => ({
      modelId: c.model_id,
      score: c.score,
      estSec: c.est_s,
      switches: c.switches,
      own: c.own
    })),
    preferred: (d.preferred as string | null) ?? undefined,
    preloaded: !!d.preloaded,
    router: d.router as string | undefined,
    switchSec: (d.switch_s as number | null) ?? undefined,
    evicted: ((d.evicted as { model_id: string; why: string }[]) ?? []).map((e) => ({ modelId: e.model_id, why: e.why }))
  }
}

export function onRunEvent(type: string, data: unknown): void {
  const d = data as Record<string, unknown>
  const runId = (d.run_id as string) ?? (d.run as WireRun | undefined)?.id
  switch (type) {
    case 'run.created': {
      const w = d.run as WireRun
      const run = toRun(w)
      const s = useRun.getState()
      if (s.messages.some((m) => m.runId === run.id)) return putRun(run)
      const time = shortTime()
      useRun.setState({
        runs: { ...s.runs, [run.id]: run },
        activeRunId: run.id,
        messages: [
          ...s.messages,
          { id: (d.user_message_id as string) ?? uid('m'), role: 'user', content: w.prompt, time, attachments: [] },
          { id: w.message_id, role: 'assistant', content: 'Planning how to split this up between the agents…', time, runId: run.id }
        ]
      })
      break
    }
    case 'run.planned':
    case 'run.status':
    case 'run.done': {
      const run = toRun(d.run as WireRun)
      putRun(run)
      const s = useRun.getState()
      if (type === 'run.planned') {
        const agents = new Set(run.steps.map((st) => st.agentId)).size
        useRun.setState({
          messages: s.messages.map((m) =>
            m.runId === run.id ? { ...m, content: `I'll do this in ${run.steps.length} step${run.steps.length === 1 ? '' : 's'} with ${agents} agent${agents === 1 ? '' : 's'}.` } : m
          )
        })
      }
      syncFinal(run)
      break
    }
    case 'step.status': {
      const step = toStep(d.step as WireStep)
      patchStep(runId, step.id, () => step)
      break
    }
    case 'step.delta':
      patchStep(runId, d.step_id as string, (st) => ({ output: (st.output ?? '') + ((d.content as string) ?? '') }))
      break
    case 'step.tool': {
      const call = d.call as StepToolCall
      patchStep(runId, d.step_id as string, (st) => {
        const calls = st.toolCalls ?? []
        const i = calls.findIndex((c) => c.id === call.id)
        return { toolCalls: i < 0 ? [...calls, call] : calls.map((c, j) => (j === i ? call : c)) }
      })
      break
    }
    case 'route.decided': {
      const decision = toDecision(d)
      const s = useRun.getState()
      useRun.setState({ decisions: [...s.decisions.filter((x) => x.id !== decision.id), decision].slice(-200) })
      break
    }
    case 'run.log': {
      const s = useRun.getState()
      useRun.setState({
        logs: [...s.logs, { id: uid('log'), time: d.time as string, level: LEVELS[d.level as string] ?? 'info', source: d.source as string, msg: d.msg as string }].slice(-300)
      })
      break
    }
  }
}

// ---- actions --------------------------------------------------------------------------------
const fail = (e: unknown): void => {
  const msg = e instanceof Error ? e.message : String(e)
  useApp.getState().toast(/\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg, 'error')
}

export async function startRun(prompt: string, attachments: { name: string; content: string }[] = []): Promise<boolean> {
  try {
    const approvals = useApp.getState().settings.approvals
    const info = await api<{ run: WireRun; user_message_id: string }>('/api/runs', {
      method: 'POST',
      body: JSON.stringify({ prompt, approvals, attachments, project_id: useProjects.getState().activeId })
    })
    onRunEvent('run.created', { run: info.run, user_message_id: info.user_message_id })
    return true
  } catch (e) {
    fail(e)
    return false
  }
}

export async function stopRun(runId: string): Promise<void> {
  try {
    await api(`/api/runs/${runId}/stop`, { method: 'POST' })
  } catch (e) {
    fail(e)
  }
}

export async function retryRun(runId: string): Promise<void> {
  try {
    await api(`/api/runs/${runId}/retry`, { method: 'POST' })
  } catch (e) {
    fail(e)
  }
}

export async function answerCheckpoint(runId: string, stepId: string, approve: boolean): Promise<void> {
  try {
    await api(`/api/runs/${runId}/steps/${stepId}/checkpoint`, { method: 'POST', body: JSON.stringify({ approve }) })
  } catch (e) {
    fail(e)
  }
}

/** Show a saved task conversation (from History) in the Workspace's autonomous view. */
export async function openTask(conversationId: string): Promise<void> {
  try {
    const conv = await api<{ project: string | null; messages: { id: string; role: 'user' | 'assistant'; content: string; created_at: number }[]; runs: WireRun[] }>(
      `/api/conversations/${conversationId}`
    )
    useProjects.getState().setActive(conv.project)
    const runs = conv.runs.map(toRun)
    const byMessage = new Map(runs.map((r) => [r.messageId, r]))
    const messages = conv.messages.map((m) => {
      const run = byMessage.get(m.id)
      const time = new Date(m.created_at * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
      return run
        ? { id: m.id, role: m.role, content: `I did this in ${run.steps.length} steps.`, time, runId: run.id }
        : { id: m.id, role: m.role, content: m.content, time }
    })
    const decisions = conv.runs.flatMap((w) => (w.routes ?? []).map(toDecision))
    useRun.setState({ messages, runs: Object.fromEntries(runs.map((r) => [r.id, r])), activeRunId: runs[runs.length - 1]?.id ?? '', decisions })
    runs.forEach(syncFinal)
    useRun.getState().setMode('autonomous')
  } catch (e) {
    fail(e)
  }
}

/** Start the autonomous view empty (no demo run) once the engine is live. */
export function resetForLive(): void {
  useRun.setState({ messages: [], runs: {}, activeRunId: '', logs: [], decisions: [] })
}
