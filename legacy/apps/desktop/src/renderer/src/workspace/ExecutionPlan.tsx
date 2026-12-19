import { useEffect, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { AlertTriangle, Check, ChevronDown, ChevronRight, ExternalLink, ListChecks, Loader2, RotateCcw, ShieldAlert } from 'lucide-react'
import { agentById, modelLabel } from '@/data/mock'
import type { Run, Step } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useModels } from '@/store/models'
import { useRun } from '@/store/run'
import { Badge, Button, Progress, STEP_ICONS, IconTile } from '@/components/ui'
import { StepStatusMark } from './StepStatus'
import { ToolCalls } from './ToolCalls'

/** Re-render every second while a live step runs, for its elapsed time. */
function useTicker(active: boolean): void {
  const [, setN] = useState(0)
  useEffect(() => {
    if (!active) return
    const id = setInterval(() => setN((n) => n + 1), 1000)
    return () => clearInterval(id)
  }, [active])
}

export function ExecutionPlan({ run }: { run: Run }): JSX.Element {
  const agents = useApp((s) => s.agents)
  const setPage = useApp((s) => s.setPage)
  const liveModels = useModels((s) => s.models)
  const { approve, reject, retry } = useRun.getState()
  const [open, setOpen] = useState<Record<string, boolean>>({})
  useTicker(!!run.live && run.steps.some((s) => s.status === 'running' || s.status === 'loading'))
  const modelName = (id: string): string => (run.live ? liveModels.find((m) => m.id === id)?.name ?? id : modelLabel(id))

  return (
    <div className="mt-4 rounded-2xl border border-line bg-surface">
      <div className="flex items-center gap-3 px-4 pb-1 pt-3.5">
        <ListChecks className="h-[18px] w-[18px]" strokeWidth={1.8} />
        <h3 className="flex-1 text-[15px] font-semibold">Execution Plan</h3>
        {(run.status === 'stopped' || run.status === 'failed') && (
          <Button size="sm" variant="secondary" icon={RotateCcw} onClick={retry}>
            Retry
          </Button>
        )}
        <Button size="sm" variant="secondary" className="bg-surface-2" onClick={() => setPage('orchestration')}>
          View Workflow <ExternalLink className="h-3.5 w-3.5" />
        </Button>
      </div>
      {run.steps.length === 0 && (
        <div className="flex items-center gap-2.5 px-4 pb-4 pt-2 text-[13px] text-muted">
          {run.status === 'planning' ? (
            <>
              <Loader2 className="h-4 w-4 animate-spin text-brand" /> The planner is breaking the task into steps…
            </>
          ) : (
            <>No plan was made{run.error ? `: ${run.error}` : '.'}</>
          )}
        </div>
      )}
      <ol className="px-4 pb-3">
        {run.steps.map((st, i) => {
          const Icon = STEP_ICONS[st.icon]
          const agent = agentById(st.agentId, agents)
          const last = i === run.steps.length - 1
          const expandable = !!run.live && (!!st.output || !!st.toolCalls?.length || !!st.error || !!st.warning)
          const expanded = open[st.id] ?? false
          return (
            <li key={st.id} className="relative py-2">
              <div className="flex items-center gap-3">
                {!last && <span className="absolute left-[10.5px] top-[30px] bottom-[-6px] w-px bg-line" aria-hidden />}
                <StepStatusMark status={st.status} progress={st.status === 'running' && run.live ? 30 : st.progress} />
                <IconTile icon={Icon} active={st.status === 'running' || st.status === 'loading'} className="hidden lg:flex" />
                <button
                  className={cn('min-w-0 flex-1 text-left', !expandable && 'cursor-default')}
                  onClick={() => expandable && setOpen({ ...open, [st.id]: !expanded })}
                  aria-expanded={expandable ? expanded : undefined}
                >
                  <div className="flex items-center gap-1 text-[13.5px] font-medium leading-snug">
                    {expandable && (expanded ? <ChevronDown className="h-3.5 w-3.5 shrink-0 text-faint" /> : <ChevronRight className="h-3.5 w-3.5 shrink-0 text-faint" />)}
                    <span>
                      {i + 1}. {st.title}
                    </span>
                  </div>
                  <div className="truncate text-[12.5px] text-muted">
                    {agent?.name ?? st.agentId} · {modelName(st.modelId)}
                    {run.live && !!st.toolCalls?.length && ` · ${st.toolCalls.length} tool call${st.toolCalls.length > 1 ? 's' : ''}`}
                    {st.approval && st.status === 'pending' && ' · asks before running'}
                  </div>
                </button>
                <div className="flex w-[136px] shrink-0 justify-end xl:w-[210px]">
                  <StepRight step={st} live={!!run.live} modelName={modelName} onApprove={approve} onReject={reject} />
                </div>
              </div>
              {st.warning && st.status === 'done' && (
                <p className="ml-[34px] mt-1 flex items-start gap-1.5 text-[12px] text-warn lg:ml-[86px]">
                  <AlertTriangle className="mt-px h-3.5 w-3.5 shrink-0" /> {st.warning}
                </p>
              )}
              {expanded && <StepDetail step={st} />}
            </li>
          )
        })}
      </ol>
      {run.status === 'awaiting' && (
        <div data-approval className="mx-4 mb-4 flex items-start gap-2.5 rounded-xl bg-warn-soft px-3.5 py-2.5 text-[12.5px] text-warn">
          <ShieldAlert className="mt-px h-4 w-4 shrink-0" />
          <span>
            <strong className="font-semibold">Approval checkpoint.</strong> The next step can create or change files in your folders. Approve to let it
            run{run.live ? ' (its file writes won’t ask again)' : ''}, or reject to stop here.
          </span>
        </div>
      )}
    </div>
  )
}

function StepRight({ step: st, live, modelName, onApprove, onReject }: { step: Step; live: boolean; modelName: (id: string) => string; onApprove: () => void; onReject: () => void }): JSX.Element | null {
  const elapsed = st.startedAt ? Math.max(0, Math.round(Date.now() / 1000 - st.startedAt)) : 0
  switch (st.status) {
    case 'done':
      return (
        <Badge tone="green" icon={Check}>
          Completed ({st.durationSec ?? 0}s)
        </Badge>
      )
    case 'running':
      return live ? (
        <span className="tabular flex items-center gap-1.5 text-[12.5px] font-medium text-brand-ink">
          <Loader2 className="h-3.5 w-3.5 animate-spin" /> Working · {elapsed}s
        </span>
      ) : (
        <div className="w-full">
          <div className="tabular mb-1.5 text-right text-[12.5px] font-medium">Running… {Math.floor(st.progress)}%</div>
          <Progress value={st.progress} />
        </div>
      )
    case 'loading':
      return <span className="text-[12.5px] font-medium text-brand-ink">Loading {modelName(st.modelId)}…</span>
    case 'pending':
      return <span className="text-[13px] text-muted">Pending</span>
    case 'cancelled':
      return <span className="text-[13px] text-danger">Cancelled</span>
    case 'failed':
      return <span className="text-[13px] text-danger">Failed</span>
    case 'skipped':
      return <span className="text-[13px] text-muted">Skipped</span>
    case 'awaiting':
      return (
        <div className="flex gap-1.5">
          <Button size="sm" variant="secondary" onClick={onReject}>
            Reject
          </Button>
          <Button size="sm" variant="primary" icon={Check} onClick={onApprove}>
            Approve
          </Button>
        </div>
      )
    default:
      return null
  }
}

function StepDetail({ step }: { step: Step }): JSX.Element {
  return (
    <div className="ml-[34px] mt-2 space-y-2 rounded-xl border border-line bg-surface-2/40 p-3 lg:ml-[86px]">
      {!!step.toolCalls?.length && <ToolCalls calls={step.toolCalls} messageId={step.id} />}
      {step.output && (
        <div className={cn('prose-chat max-h-80 overflow-y-auto text-[13px]', step.status === 'running' && 'caret')}>
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{step.output}</ReactMarkdown>
        </div>
      )}
      {step.error && <p className="text-[12.5px] text-danger">{step.error}</p>}
    </div>
  )
}
