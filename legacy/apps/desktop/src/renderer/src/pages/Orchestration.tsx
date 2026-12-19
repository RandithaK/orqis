import { useEffect, useState } from 'react'
import { ArrowRight, Gauge, GitBranch, Hand, RotateCcw, Route, ShieldCheck, Timer, Coins, Shuffle, Zap } from 'lucide-react'
import { Badge, Button, Card, CardHeader, Field, Page, PageHeader, Progress, Segmented, STEP_ICONS, Toggle, inputCls } from '@/components/ui'
import { agentById } from '@/data/mock'
import { useModelLabel } from '@/lib/modelName'
import type { PlanCost, Run, Step } from '@/data/types'
import { cn } from '@/lib/util'
import { useWidth } from '@/components/charts'
import { api } from '@/api/client'
import { useApp, type ResidencyPolicy } from '@/store/app'
import { useConnection } from '@/store/connection'
import { useActiveRun, useRun } from '@/store/run'
import { StepStatusMark } from '@/workspace/StepStatus'
import { RUN_BADGE } from '@/workspace/LivePanel'

export function OrchestrationPage(): JSX.Element {
  const modelLabel = useModelLabel()
  const run = useActiveRun()
  const allDecisions = useRun((s) => s.decisions)
  const decisions = allDecisions.filter((d) => !d.runId || d.runId === run?.id)
  if (!run)
    return (
      <Page>
        <PageHeader title="Orchestration" subtitle="How Orqis plans, routes and schedules multi-agent tasks." />
        <Card className="p-8 text-center text-[13px] text-muted">No task has run yet. Start one in the Workspace (Autonomous mode) and its workflow graph, routing decisions and token use will appear here.</Card>
        <div className="mt-5 grid max-w-[980px] grid-cols-2 items-start gap-5">
          <SchedulerSettings />
          <LearnedSpeeds />
        </div>
      </Page>
    )
  const tokens = run.steps.reduce((s, x) => s + x.tokens, 0)
  const budget = run.steps.reduce((s, x) => s + x.tokenBudget, 0)
  const switches = decisions.filter((d) => d.switchSec).length
  const switchTime = decisions.reduce((s, d) => s + (d.switchSec ?? 0), 0)

  return (
    <Page>
      <PageHeader title="Orchestration" subtitle={`How Orqis is decomposing, routing and scheduling “${run.title}”.`} actions={<Badge tone={RUN_BADGE[run.status].tone}>{RUN_BADGE[run.status].label}</Badge>} />
      <div className="mb-5 grid grid-cols-4 gap-4">
        <Stat icon={GitBranch} label="Steps completed" value={`${run.steps.filter((s) => s.status === 'done').length} / ${run.steps.length}`} />
        <Stat icon={Route} label="Routing decisions" value={String(decisions.length)} />
        <Stat
          icon={Shuffle}
          label="Model switches"
          value={`${switches}`}
          sub={
            run.estimate?.actual && run.estimate.router === 'adaptive'
              ? `${switchTime.toFixed(1)}s loading · ${run.estimate.actual.switches} during steps vs ${run.estimate.baseline.switches} with static routing`
              : `${switchTime.toFixed(1)}s spent loading`
          }
        />
        <Stat icon={Coins} label="Tokens used" value={tokens.toLocaleString()} sub={`of ${budget.toLocaleString()} budgeted`} />
      </div>
      <Card className="mb-5">
        <CardHeader icon={GitBranch} title="Workflow graph" subtitle="Each node is a sub-task; arrows are data dependencies. The scheduler runs a node once all its inputs are done." />
        <WorkflowGraph run={run} />
      </Card>
      <div className="grid grid-cols-5 gap-5">
        <Card className="col-span-3">
          <CardHeader icon={Route} title="Routing decisions" subtitle="Why each step went to the model it did" />
          <ul className="max-h-[520px] divide-y divide-line overflow-y-auto px-5 pb-2 pt-2">
            {[...decisions].reverse().map((d) => (
              <li key={d.id} className="py-3.5">
                <div className="flex items-center gap-2 text-[13.5px]">
                  <span className="font-semibold">{d.step}</span>
                  <ArrowRight className="h-3.5 w-3.5 text-faint" />
                  <Badge tone="green">{modelLabel(d.modelId)}</Badge>
                  {d.preferred && d.preferred !== d.modelId && <Badge tone="blue">instead of {modelLabel(d.preferred)}</Badge>}
                  {d.preloaded && (
                    <Badge tone="gray" icon={Zap}>
                      Preloaded
                    </Badge>
                  )}
                  <span className="ml-auto text-[12px] text-faint">{d.time}</span>
                </div>
                <p className="mt-1 text-[12.5px] text-muted">
                  {d.agent} · {d.reason}
                </p>
                <div className="mt-2.5 grid grid-cols-3 gap-3">
                  {d.candidates.map((c) => (
                    <div key={c.modelId} className="text-[11.5px]">
                      <div className="mb-1 flex justify-between">
                        <span className={c.modelId === d.modelId ? 'font-medium text-ink' : 'text-muted'}>{modelLabel(c.modelId)}</span>
                        <span className="tabular text-muted">{c.score.toFixed(2)}</span>
                      </div>
                      <Progress value={c.score * 100} tone={c.modelId === d.modelId ? 'brand' : 'light'} className="h-1.5" />
                      {c.estSec != null && (
                        <div className="tabular mt-1 text-faint">
                          ~{c.estSec.toFixed(0)}s left · {c.switches} switch{c.switches === 1 ? '' : 'es'}
                          {c.own ? ' · own model' : ''}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
                {(!!d.switchSec || !!d.evicted?.length) && (
                  <div className="mt-2.5 rounded-lg bg-surface-2 px-3 py-2 text-[12px] text-muted">
                    {!!d.switchSec && (
                      <div className="flex items-center gap-1.5">
                        <Timer className="h-3.5 w-3.5" /> Model switch: loaded in {d.switchSec}s
                      </div>
                    )}
                    {d.evicted?.map((e) => (
                      <div key={e.modelId} className="mt-0.5">
                        Evicted <span className="font-medium text-ink">{modelLabel(e.modelId)}</span> — {e.why}
                      </div>
                    ))}
                  </div>
                )}
              </li>
            ))}
          </ul>
        </Card>
        <div className="col-span-2 space-y-5">
          {run.estimate && <RoutingPlan run={run} />}
          <TokenBudget run={run} />
          <SchedulerSettings />
          <LearnedSpeeds refreshKey={run.status} />
        </div>
      </div>
    </Page>
  )
}

function Stat({ icon: Icon, label, value, sub }: { icon: typeof Route; label: string; value: string; sub?: string }): JSX.Element {
  return (
    <Card className="px-5 py-4">
      <div className="flex items-center gap-2 text-[12.5px] text-muted">
        <Icon className="h-4 w-4" /> {label}
      </div>
      <div className="tabular mt-1.5 text-[24px] font-semibold tracking-[-0.02em]">{value}</div>
      {sub && <div className="text-[12px] text-muted">{sub}</div>}
    </Card>
  )
}

const MAX_NODE_W = 190
const MIN_NODE_W = 108
const NODE_H = 76
const GAP_X = 30
const GAP_Y = 22
const PAD = 24
const ARC = 34

function depthOf(s: Step, steps: Step[]): number {
  return s.dependsOn.length ? 1 + Math.max(...s.dependsOn.map((id) => depthOf(steps.find((x) => x.id === id)!, steps))) : 0
}

function layout(steps: Step[], NODE_W: number): Map<string, { x: number; y: number }> {
  const depth = new Map<string, number>()
  const d = (s: Step): number => {
    if (depth.has(s.id)) return depth.get(s.id)!
    const v = s.dependsOn.length ? 1 + Math.max(...s.dependsOn.map((id) => d(steps.find((x) => x.id === id)!))) : 0
    depth.set(s.id, v)
    return v
  }
  steps.forEach(d)
  const rows = new Map<number, number>()
  const pos = new Map<string, { x: number; y: number }>()
  for (const s of steps) {
    const col = depth.get(s.id)!
    const row = rows.get(col) ?? 0
    rows.set(col, row + 1)
    pos.set(s.id, { x: PAD + col * (NODE_W + GAP_X), y: PAD + ARC + row * (NODE_H + GAP_Y) })
  }
  return pos
}

function WorkflowGraph({ run }: { run: Run }): JSX.Element {
  const modelLabel = useModelLabel()
  const agents = useApp((s) => s.agents)
  const [ref, avail] = useWidth<HTMLDivElement>()
  const cols = 1 + Math.max(0, ...run.steps.map((s) => depthOf(s, run.steps)))
  const NODE_W = Math.round(Math.max(MIN_NODE_W, Math.min(MAX_NODE_W, (avail - PAD * 2 - GAP_X * (cols - 1)) / cols)))
  const pos = layout(run.steps, NODE_W)
  const pts = [...pos.values()]
  const width = Math.max(...pts.map((p) => p.x)) + NODE_W + PAD
  const height = Math.max(...pts.map((p) => p.y)) + NODE_H + PAD

  return (
    <div ref={ref} className="overflow-x-auto px-5 pb-5 pt-2">
      <div className="relative mx-auto" style={{ width, height }}>
        <svg width={width} height={height} className="absolute inset-0" aria-hidden>
          <defs>
            <marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
              <path d="M0,0 L10,5 L0,10 z" fill="var(--axis)" />
            </marker>
          </defs>
          {run.steps.flatMap((s) =>
            s.dependsOn.map((dep) => {
              const a = pos.get(dep)!
              const b = pos.get(s.id)!
              const target = s.status === 'running' || s.status === 'loading'
              const adjacent = b.x - a.x <= NODE_W + GAP_X && a.y === b.y
              const path = adjacent
                ? `M${a.x + NODE_W},${a.y + NODE_H / 2} C${a.x + NODE_W + GAP_X / 2},${a.y + NODE_H / 2} ${b.x - GAP_X / 2},${b.y + NODE_H / 2} ${b.x - 2},${b.y + NODE_H / 2}`
                : `M${a.x + NODE_W / 2},${a.y} C${a.x + NODE_W / 2},${a.y - ARC} ${b.x + NODE_W / 2},${b.y - ARC} ${b.x + NODE_W / 2},${b.y - 2}`
              return (
                <path
                  key={`${dep}-${s.id}`}
                  d={path}
                  fill="none"
                  stroke={target ? 'rgb(var(--brand))' : 'var(--axis)'}
                  strokeWidth={target ? 2 : 1.5}
                  strokeDasharray={target ? '5 4' : undefined}
                  markerEnd="url(#arrow)"
                >
                  {target && <animate attributeName="stroke-dashoffset" from="18" to="0" dur="0.8s" repeatCount="indefinite" />}
                </path>
              )
            })
          )}
        </svg>
        {run.steps.map((s, i) => {
          const p = pos.get(s.id)!
          const Icon = STEP_ICONS[s.icon]
          const active = s.status === 'running' || s.status === 'loading'
          return (
            <div
              key={s.id}
              className={cn(
                'absolute flex flex-col justify-between rounded-xl border bg-surface px-3 py-2.5 shadow-card transition-colors',
                active ? 'border-brand ring-4 ring-brand/10' : s.status === 'awaiting' ? 'border-warn' : s.status === 'done' ? 'border-brand/30' : 'border-line'
              )}
              style={{ left: p.x, top: p.y, width: NODE_W, height: NODE_H }}
            >
              <div className="flex items-start gap-1.5" title={`${s.title} · ${agentById(s.agentId, agents)?.name ?? ''}`}>
                <Icon className="mt-px h-4 w-4 shrink-0 text-muted" />
                <span className="line-clamp-2 flex-1 text-[12px] font-semibold leading-tight">
                  {i + 1}. {s.short}
                </span>
                <StepStatusMark status={s.status} progress={s.progress} size={16} />
              </div>
              <div className="flex items-center gap-1.5 text-[11px]">
                <span className="truncate rounded bg-surface-2 px-1.5 py-px">{modelLabel(s.modelId)}</span>
                {s.approval && <Hand className="h-3 w-3 text-warn" aria-label="Approval checkpoint" />}
              </div>
            </div>
          )
        })}
      </div>
    </div>
  )
}

function TokenBudget({ run }: { run: Run }): JSX.Element {
  return (
    <Card>
      <CardHeader icon={Coins} title="Context & token budget" subtitle="Per-step budgets; older context is compressed past 90%" />
      <ul className="space-y-3 px-5 pb-5 pt-4">
        {run.steps.map((s) => {
          const pct = (s.tokens / s.tokenBudget) * 100
          return (
            <li key={s.id}>
              <div className="mb-1 flex justify-between text-[12.5px]">
                <span className={s.status === 'pending' ? 'text-muted' : ''}>{s.short}</span>
                <span className="tabular text-muted">
                  {s.tokens.toLocaleString()} / {(s.tokenBudget / 1000).toFixed(0)}k
                </span>
              </div>
              <Progress value={pct} tone={pct > 90 ? 'warn' : 'brand'} className="h-1.5" />
            </li>
          )
        })}
      </ul>
    </Card>
  )
}

function SchedulerSettings(): JSX.Element {
  const settings = useApp((s) => s.settings)
  const update = useApp((s) => s.updateSettings)
  const live = useConnection((s) => s.status === 'live')
  const [engine, setEngine] = useState<EngineSettings | null>(null)

  useEffect(() => {
    if (!live) return
    api<EngineSettings>('/api/orchestration')
      .then((r) => {
        setEngine(r)
        update({ residencyPolicy: r.residency_policy as ResidencyPolicy, approvals: r.approvals })
      })
      .catch(() => undefined)
  }, [live, update])

  const save = async (patch: { router?: string; residency_policy?: string; preload?: boolean; approvals?: boolean }): Promise<void> => {
    if (!live) return
    try {
      setEngine(await api('/api/orchestration', { method: 'PUT', body: JSON.stringify(patch) }))
    } catch (e) {
      useApp.getState().toast(e instanceof Error ? e.message : String(e), 'error')
    }
  }
  return (
    <Card>
      <CardHeader icon={ShieldCheck} title="Scheduling & safeguards" />
      <div className="space-y-5 px-5 pb-5 pt-4">
        {live && engine && (
          <Field label="Model routing" hint={ROUTER_HINT[engine.router]}>
            <Segmented<'adaptive' | 'static'>
              size="sm"
              value={engine.router}
              onChange={(v) => void save({ router: v })}
              options={[
                { id: 'adaptive', label: 'Adaptive' },
                { id: 'static', label: "Agent's own model" }
              ]}
            />
          </Field>
        )}
        <Field
          label="Residency policy"
          hint={{ workflow: 'Unloads models the plan no longer needs, then the one needed furthest in the future.', lru: 'Unloads the least recently used model first.', static: 'Keeps only the model in use; unloads the others.' }[settings.residencyPolicy]}
        >
          <Segmented<ResidencyPolicy>
            size="sm"
            value={settings.residencyPolicy}
            onChange={(v) => {
              update({ residencyPolicy: v })
              void save({ residency_policy: v })
            }}
            options={[
              { id: 'workflow', label: 'Workflow-aware' },
              { id: 'lru', label: 'LRU' },
              { id: 'static', label: 'Static' }
            ]}
          />
        </Field>
        {live && engine && (
          <div className="flex items-center gap-3">
            <div className="flex-1">
              <div className="text-[13px] font-medium">Preload the next model</div>
              <div className="text-[12px] text-muted">Load it while the current step runs, when both fit in VRAM</div>
            </div>
            <Toggle checked={engine.preload} onChange={(v) => void save({ preload: v })} label="Preload the next model" />
          </div>
        )}
        {!live && (
          <Field label="Fallback when a model doesn't fit">
            <select value={settings.fallback} onChange={(e) => update({ fallback: e.target.value as typeof settings.fallback })} className={inputCls}>
              <option value="smaller-model">Route to the next-best smaller model</option>
              <option value="cpu-offload">Offload layers to CPU (slower)</option>
              <option value="stop">Stop and ask me</option>
            </select>
          </Field>
        )}
        <div className="flex items-center gap-3">
          <div className="flex-1">
            <div className="text-[13px] font-medium">Approval checkpoints</div>
            <div className="text-[12px] text-muted">Pause before plan steps that create or change files</div>
          </div>
          <Toggle
            checked={settings.approvals}
            onChange={(v) => {
              update({ approvals: v })
              void save({ approvals: v })
            }}
            label="Approval checkpoints"
          />
        </div>
        {!live && (
          <Field label={`Simulation speed — ${settings.simSpeed}×`} hint="Demo only: speeds up the simulated engine.">
            <input type="range" min={1} max={8} step={1} value={settings.simSpeed} onChange={(e) => update({ simSpeed: +e.target.value })} className="w-full" />
          </Field>
        )}
      </div>
    </Card>
  )
}


interface EngineSettings {
  router: 'adaptive' | 'static'
  routers: string[]
  residency_policy: string
  policies: string[]
  preload: boolean
  allow_downgrade: boolean
  approvals: boolean
}

const ROUTER_HINT: Record<EngineSettings['router'], string> = {
  adaptive:
    'Plans every remaining step at once. A step may run on a more capable model that is already loaded when that is quicker than switching. Agents never get a weaker model.',
  static: "Every step runs on its agent's own model."
}

const fmtSec = (s: number): string => (s >= 60 ? `${Math.floor(s / 60)}m ${Math.round(s % 60)}s` : `${s.toFixed(0)}s`)

/** Expected time of this run's plan vs the static + LRU baseline, split into generating and switching models. */
function RoutingPlan({ run }: { run: Run }): JSX.Element {
  const modelLabel = useModelLabel()
  const est = run.estimate!
  const adaptive = est.router === 'adaptive'
  const labels = { adaptive: 'Adaptive plan', greedy: 'Greedy plan', static: 'Static plan' }
  const rows: { label: string; cost: PlanCost; current: boolean }[] = [
    { label: `${labels[est.router]} (this run)`, cost: est.plan, current: true },
    { label: `Baseline (${est.baseline_label})`, cost: est.baseline, current: false }
  ]
  const max = Math.max(...rows.map((r) => r.cost.total_s), 1)
  const saved = est.baseline.total_s - est.plan.total_s
  const sequence = est.plan.steps.map((s) => modelLabel(s.model_id).replace(/^Qwen3\s*/, ''))
  return (
    <Card>
      <CardHeader icon={Gauge} title="Routing plan" subtitle="Expected at planning time" />
      <div className="space-y-4 px-5 pb-5 pt-4">
        {rows.map((r) => (
          <div key={r.label}>
            <div className="mb-1.5 flex items-baseline justify-between gap-3 text-[12.5px]">
              <span className={r.current ? 'font-medium' : 'text-muted'}>{r.label}</span>
              <span className="tabular shrink-0 text-muted">
                ~{fmtSec(r.cost.total_s)} · {r.cost.switches} switch{r.cost.switches === 1 ? '' : 'es'}
              </span>
            </div>
            <div className="flex h-2.5 overflow-hidden rounded-full bg-surface-2" role="img" aria-label={`${r.label}: ${r.cost.exec_s.toFixed(0)}s generating, ${r.cost.load_s.toFixed(0)}s switching models`}>
              <div className={cn('h-full', r.current ? 'bg-brand' : 'bg-brand/45')} style={{ width: `${(r.cost.exec_s / max) * 100}%` }} />
              {r.cost.load_s > 0 && <div className="ml-[2px] h-full bg-warn" style={{ width: `${(r.cost.load_s / max) * 100}%` }} />}
            </div>
          </div>
        ))}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11.5px] text-muted">
          <span className="inline-flex items-center gap-1.5">
            <span className="h-2 w-2 rounded-sm bg-brand" /> Generating
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="h-2 w-2 rounded-sm bg-warn" /> Switching models
          </span>
          {adaptive && Math.abs(saved) >= 0.5 && (
            <span className="ml-auto font-medium text-ink">{saved > 0 ? `~${fmtSec(saved)} faster than baseline` : `~${fmtSec(-saved)} slower than baseline`}</span>
          )}
        </div>
        {sequence.length > 0 && (
          <div className="rounded-lg bg-surface-2 px-3 py-2 text-[12px] text-muted">
            <span className="text-ink">Planned models:</span> {sequence.join(' → ')}
            {est.actual && (
              <div className="mt-0.5">
                <span className="text-ink">So far:</span> {est.actual.switches} switch{est.actual.switches === 1 ? '' : 'es'}, {est.actual.load_s.toFixed(1)}s loading
                {!!est.actual.hidden_load_s && `, ${est.actual.hidden_load_s.toFixed(1)}s hidden by preloading`}
              </div>
            )}
          </div>
        )}
      </div>
    </Card>
  )
}

interface LearnedStats {
  models: Record<string, { gen_tps?: number; prefill_tps?: number; load_s?: number; gen_n?: number; load_n?: number }>
  agents: Record<string, { prompt_tokens: number; completion_tokens: number; n: number }>
  costs: Record<string, { name: string; vram_gb: number; load_s: number; gen_tps: number; prefill_tps: number; capability: number }>
}

/** The numbers the adaptive router plans with, and how many real runs they come from. */
function LearnedSpeeds({ refreshKey }: { refreshKey?: string }): JSX.Element | null {
  const live = useConnection((s) => s.status === 'live')
  const [stats, setStats] = useState<LearnedStats | null>(null)
  useEffect(() => {
    if (!live) return
    api<LearnedStats>('/api/routing/stats').then(setStats).catch(() => undefined)
  }, [live, refreshKey])
  if (!live || !stats) return null
  const ids = Object.keys(stats.costs).sort((a, b) => stats.costs[a].capability - stats.costs[b].capability)
  const reset = async (): Promise<void> => {
    try {
      setStats(await api<LearnedStats>('/api/routing/stats', { method: 'DELETE' }))
      useApp.getState().toast('Learned speeds cleared; the router uses the model profiles again')
    } catch (e) {
      useApp.getState().toast(e instanceof Error ? e.message : String(e), 'error')
    }
  }
  return (
    <Card>
      <CardHeader
        icon={Timer}
        title="Learned speeds"
        subtitle="Measured during real tasks"
        action={
          <Button size="sm" variant="ghost" icon={RotateCcw} onClick={() => void reset()}>
            Reset
          </Button>
        }
      />
      <div className="overflow-x-auto px-5 pb-4 pt-2">
        <table className="w-full text-[12.5px]">
          <thead>
            <tr className="text-left text-[11.5px] text-muted">
              <th className="py-1.5 font-medium">Model</th>
              <th className="py-1.5 text-right font-medium">Generate</th>
              <th className="py-1.5 text-right font-medium">Prompt</th>
              <th className="py-1.5 text-right font-medium">Switch</th>
            </tr>
          </thead>
          <tbody className="tabular">
            {ids.map((id) => {
              const c = stats.costs[id]
              const m = stats.models[id] ?? {}
              const tag = (n?: number): string => (n ? '' : '*')
              return (
                <tr key={id} className="border-t border-line">
                  <td className="py-1.5 font-medium">{c.name}</td>
                  <td className="py-1.5 text-right">
                    {c.gen_tps.toFixed(0)} tok/s{tag(m.gen_n)}
                  </td>
                  <td className="py-1.5 text-right">
                    {Math.round(c.prefill_tps).toLocaleString()} tok/s{tag(m.prefill_tps ? 1 : 0)}
                  </td>
                  <td className="py-1.5 text-right">
                    {c.load_s.toFixed(1)}s{tag(m.load_n)}
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
        <p className="mt-2 text-[11.5px] text-muted">
          * profile estimate, not yet measured in a task. {Object.keys(stats.agents).length > 0 && `Token use is learned for ${Object.keys(stats.agents).length} agent${Object.keys(stats.agents).length === 1 ? '' : 's'}.`}
        </p>
      </div>
    </Card>
  )
}
