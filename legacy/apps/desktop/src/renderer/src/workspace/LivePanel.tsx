import { useEffect, useRef, useState } from 'react'
import { Activity, Info, Layers, Monitor } from 'lucide-react'
import { Badge, Card, CardHeader, IconTile, Progress, STEP_ICONS, Tabs } from '@/components/ui'
import { agentById, MODELS } from '@/data/mock'
import { useModelLabel } from '@/lib/modelName'
import type { LogLevel, Residency, RunStatus } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { liveStateStyle } from '@/pages/LiveModels'
import { useConnection } from '@/store/connection'
import { useModels } from '@/store/models'
import { fmt, useResources } from '@/store/resources'
import { useActiveRun, useRun } from '@/store/run'
import { StepStatusMark } from './StepStatus'

export const RUN_BADGE: Record<RunStatus, { tone: 'green' | 'amber' | 'gray' | 'red'; label: string }> = {
  planning: { tone: 'green', label: 'Planning' },
  running: { tone: 'green', label: 'Running' },
  failed: { tone: 'red', label: 'Failed' },
  awaiting: { tone: 'amber', label: 'Needs approval' },
  done: { tone: 'gray', label: 'Completed' },
  stopped: { tone: 'red', label: 'Stopped' }
}

export const LOG_DOT: Record<LogLevel, string> = {
  info: 'bg-faint',
  route: 'bg-info',
  tool: 'bg-[#8b5cf6]',
  warn: 'bg-warn',
  error: 'bg-danger',
  ok: 'bg-brand'
}

export function LiveExecution(): JSX.Element {
  const run = useActiveRun()
  const [tab, setTab] = useState<'workflow' | 'agents' | 'logs'>('workflow')
  return (
    <Card className="flex min-h-0 flex-col">
      <CardHeader icon={Activity} title="Live Execution" action={run && <Badge tone={RUN_BADGE[run.status].tone}>{RUN_BADGE[run.status].label}</Badge>} />
      <Tabs
        className="mx-5 mt-3"
        value={tab}
        onChange={setTab}
        tabs={[
          { id: 'workflow', label: 'Workflow' },
          { id: 'agents', label: 'Agents' },
          { id: 'logs', label: 'Logs' }
        ]}
      />
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3">
        {tab === 'workflow' && <WorkflowList />}
        {tab === 'agents' && <AgentList />}
        {tab === 'logs' && <LogList />}
      </div>
    </Card>
  )
}

function WorkflowList(): JSX.Element | null {
  const run = useActiveRun()
  if (!run) return null
  return (
    <ol className="relative space-y-1.5 pl-5">
      <span className="absolute bottom-6 left-[5px] top-6 border-l border-dashed border-line" aria-hidden />
      {run.steps.map((st) => {
        const active = ['running', 'loading', 'awaiting'].includes(st.status)
        return (
          <li key={st.id} className={cn('relative flex items-center gap-3 rounded-full py-1 pl-1 pr-3 transition-colors', active ? 'bg-brand-soft' : 'border border-transparent')}>
            <IconTile icon={STEP_ICONS[st.icon]} active={active} className={active ? 'bg-surface' : ''} />
            <span className={cn('flex-1 truncate text-[13.5px]', active && 'font-semibold')}>{st.short}</span>
            <StepStatusMark status={st.status === 'running' ? 'running' : st.status} progress={st.progress} size={20} />
          </li>
        )
      })}
    </ol>
  )
}

function AgentList(): JSX.Element | null {
  const modelLabel = useModelLabel()
  const run = useActiveRun()
  const agents = useApp((s) => s.agents)
  if (!run) return null
  const ids = [...new Set(run.steps.map((s) => s.agentId))]
  return (
    <ul className="space-y-1">
      {ids.map((id) => {
        const steps = run.steps.filter((s) => s.agentId === id)
        const working = steps.find((s) => s.status === 'running' || s.status === 'loading')
        const waiting = steps.some((s) => s.status === 'awaiting')
        const done = steps.every((s) => s.status === 'done')
        const agent = agentById(id, agents)
        const label = working ? (working.status === 'loading' ? 'Loading model' : 'Working') : waiting ? 'Waiting' : done ? 'Done' : 'Queued'
        const tone = working ? 'green' : waiting ? 'amber' : done ? 'outline' : 'gray'
        return (
          <li key={id} className="flex items-center gap-3 rounded-xl px-2 py-2 hover:bg-surface-2">
            <span className={cn('h-2 w-2 rounded-full', working ? 'animate-pulse2 bg-brand' : done ? 'bg-brand/40' : 'bg-line')} />
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13.5px] font-medium">{agent?.name ?? id}</div>
              <div className="truncate text-[12px] text-muted">{modelLabel(steps[0].modelId)}</div>
            </div>
            <Badge tone={tone}>{label}</Badge>
          </li>
        )
      })}
    </ul>
  )
}

function LogList(): JSX.Element {
  const logs = useRun((s) => s.logs)
  const end = useRef<HTMLDivElement>(null)
  useEffect(() => end.current?.scrollIntoView({ block: 'end' }), [logs.length])
  return (
    <div className="space-y-1.5 font-mono text-[11.5px] leading-snug">
      {logs.slice(-80).map((l) => (
        <div key={l.id} className="flex gap-2">
          <span className="tabular shrink-0 text-faint">{l.time}</span>
          <span className={cn('mt-[5px] h-1.5 w-1.5 shrink-0 rounded-full', LOG_DOT[l.level])} />
          <span className="min-w-0">
            <span className="text-muted">{l.source}</span> <span className="text-ink">{l.msg}</span>
          </span>
        </div>
      ))}
      <div ref={end} />
    </div>
  )
}

export const RESIDENCY: Record<Residency, { label: string; tone: 'green' | 'amber' | 'gray'; dot: string }> = {
  loaded: { label: 'Loaded', tone: 'green', dot: 'bg-brand' },
  loading: { label: 'Loading…', tone: 'amber', dot: 'bg-warn animate-pulse2' },
  unloading: { label: 'Unloading…', tone: 'amber', dot: 'bg-warn' },
  'on-demand': { label: 'On Demand', tone: 'gray', dot: 'bg-surface-3 ring-1 ring-line' }
}

export function ModelResidency(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  return live ? <LiveResidency /> : <DemoResidency />
}

function LiveResidency(): JSX.Element {
  const models = useModels((s) => s.models).filter((m) => m.installed)
  const setPage = useApp((s) => s.setPage)
  return (
    <Card>
      <CardHeader
        icon={Layers}
        title="Model Residency"
        action={
          <button onClick={() => setPage('models')} className="text-[12.5px] font-medium text-brand-ink hover:underline">
            Manage
          </button>
        }
      />
      <ul className="space-y-1 px-5 pb-4 pt-3">
        {models.map((m) => {
          const st = liveStateStyle[m.state]
          return (
            <li key={m.id} className="flex items-center gap-3 py-1">
              <span className={cn('h-2.5 w-2.5 shrink-0 rounded-full', st.dot)} />
              <span className="min-w-0 flex-1 truncate text-[14px]">{m.name}</span>
              {m.state === 'loaded' && m.vram_gb !== null && <span className="tabular text-[12px] text-muted">{m.vram_gb.toFixed(1)} GB</span>}
              <Badge tone={st.tone}>{st.label}</Badge>
            </li>
          )
        })}
        {!models.length && <li className="text-[12.5px] text-muted">No models downloaded yet.</li>}
      </ul>
    </Card>
  )
}

function DemoResidency(): JSX.Element {
  const residency = useRun((s) => s.residency)
  const policy = useApp((s) => s.settings.residencyPolicy)
  const policyName = ({ lru: 'Least recently used', static: 'Static' } as Record<string, string>)[policy] ?? policy
  return (
    <Card>
      <CardHeader
        icon={Layers}
        title="Model Residency"
        action={
          <span title={`Policy: ${policyName}. The policy decides which models stay in VRAM when a step needs room; others load on demand.`} className="cursor-help text-muted">
            <Info className="h-[18px] w-[18px]" />
          </span>
        }
      />
      <ul className="space-y-1 px-5 pb-4 pt-3">
        {MODELS.map((m) => {
          const r = RESIDENCY[residency[m.id] ?? 'on-demand']
          return (
            <li key={m.id} className="flex items-center gap-3 py-1">
              <span className={cn('h-2.5 w-2.5 rounded-full', r.dot)} />
              <span className="flex-1 text-[14px]">
                {m.name}
              </span>
              <Badge tone={r.tone}>{r.label}</Badge>
            </li>
          )
        })}
      </ul>
    </Card>
  )
}

export function SystemResources(): JSX.Element {
  const m = useResources()
  const { vramLimit, ramLimit } = useApp((s) => s.settings)
  const rows = [
    {
      label: 'VRAM (GPU)',
      value: m.vram === null ? 'n/a' : `${m.vram.toFixed(1)} / ${vramLimit.toFixed(1)} GB (${Math.round((m.vram / vramLimit) * 100)}%)`,
      pct: m.vram === null ? 0 : (m.vram / vramLimit) * 100
    },
    { label: 'RAM', value: `${m.ram.toFixed(1)} / ${ramLimit.toFixed(1)} GB (${Math.round((m.ram / ramLimit) * 100)}%)`, pct: (m.ram / ramLimit) * 100 },
    { label: 'GPU Utilisation', value: fmt(m.gpu, 0, '%'), pct: m.gpu ?? 0 },
    { label: 'CPU Utilisation', value: `${Math.round(m.cpu)}%`, pct: m.cpu, light: true }
  ]
  return (
    <Card>
      <CardHeader icon={Monitor} title="System Resources" />
      <div className="space-y-3.5 px-5 pb-5 pt-3">
        {rows.map((r) => (
          <div key={r.label}>
            <div className="mb-1.5 flex justify-between text-[13px]">
              <span>{r.label}</span>
              <span className="tabular text-[12.5px] text-ink/80">{r.value}</span>
            </div>
            <Progress value={r.pct} tone={r.pct > 92 ? 'warn' : r.light ? 'light' : 'brand'} />
          </div>
        ))}
      </div>
    </Card>
  )
}
