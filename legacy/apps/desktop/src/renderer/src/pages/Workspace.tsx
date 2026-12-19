import { useEffect, useRef, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { Clock, Layers, MessageSquare, MonitorCheck, Paperclip, Pencil, Play, RotateCcw, Route, Share, Square, User } from 'lucide-react'
import { Logo } from '@/components/Logo'
import { Badge, Button } from '@/components/ui'
import { useModelLabel } from '@/lib/modelName'
import type { Message } from '@/data/types'
import { downloadText, fmtDuration } from '@/lib/util'
import { useApp } from '@/store/app'
import { useActiveRun, useRun } from '@/store/run'
import { ArtifactsCard } from '@/workspace/Artifacts'
import { Composer } from '@/workspace/Composer'
import { ExecutionPlan } from '@/workspace/ExecutionPlan'
import { LiveExecution, ModelResidency, SystemResources } from '@/workspace/LivePanel'
import { ChatInfoPanel, LiveChatHeader, LiveChatThread } from '@/workspace/LiveChat'
import { useConnection } from '@/store/connection'
import { startRun } from '@/store/liveRuns'
import { useTools } from '@/store/tools'

export function WorkspacePage(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  const mode = useRun((s) => s.mode)
  // Live chat has its own thread; agent runs (live or demo) render through the run store.
  const liveChat = live && mode !== 'autonomous'  // chat and image modes share the conversation thread
  return (
    <div className="flex h-full gap-4 pb-4 pr-4">
      <section className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-line bg-surface shadow-card">
        {liveChat ? <LiveChatHeader /> : <Header />}
        {liveChat ? <LiveChatThread /> : <Thread />}
        <Composer />
      </section>
      <aside className="flex w-[330px] shrink-0 flex-col gap-4 overflow-y-auto xl:w-[400px] 2xl:w-[450px]">
        <div className="flex min-h-[280px] flex-1 flex-col">{liveChat ? <ChatInfoPanel /> : <LiveExecution />}</div>
        <ModelResidency />
        <SystemResources />
      </aside>
    </div>
  )
}

function Header(): JSX.Element {
  const run = useActiveRun()
  const mode = useRun((s) => s.mode)
  const messages = useRun((s) => s.messages)
  const { run: start, stop } = useRun.getState()
  const toast = useApp((s) => s.toast)
  const [editing, setEditing] = useState(false)
  const [title, setTitle] = useState(run?.title ?? '')
  useEffect(() => setTitle(run?.title ?? ''), [run?.title])

  const commit = (): void => {
    setEditing(false)
    if (!run || !title.trim()) return
    const s = useRun.getState()
    useRun.setState({ runs: { ...s.runs, [run.id]: { ...run, title: title.trim() } } })
  }

  const exportChat = (): void => {
    const md = messages.map((m) => `**${m.role === 'user' ? 'You' : 'Orqis'}** (${m.time})\n\n${m.target ?? m.content}`).join('\n\n---\n\n')
    downloadText(`${(run?.title ?? 'conversation').replace(/[^\w-]+/g, '_')}.md`, `# ${run?.title ?? 'Conversation'}\n\n${md}\n`, 'text/markdown')
    toast('Conversation exported as Markdown')
  }

  const status = run?.status
  const busy = status === 'running' || status === 'awaiting' || status === 'planning'
  // Live runs: run time comes from the engine's timestamps; tick every second while it runs.
  const [, setTick] = useState(0)
  useEffect(() => {
    if (!run?.live || !busy) return
    const id = setInterval(() => setTick((n) => n + 1), 1000)
    return () => clearInterval(id)
  }, [run?.live, busy])
  const elapsed = run?.live && run.createdTs ? (run.finishedTs ?? Date.now() / 1000) - run.createdTs : run?.elapsed ?? 0

  return (
    <div className="border-b border-line px-5 pb-4 pt-4 xl:px-6 xl:pt-5">
      <div className="flex items-center gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            {editing ? (
              <input
                autoFocus
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                onBlur={commit}
                onKeyDown={(e) => e.key === 'Enter' && commit()}
                className="w-full max-w-[520px] rounded-lg border border-line bg-surface px-2 py-0.5 text-[22px] font-semibold tracking-[-0.02em] focus:outline-none focus:ring-2 focus:ring-brand/20"
              />
            ) : (
              <>
                <h1 className="truncate text-[19px] font-semibold tracking-[-0.02em] xl:text-[22px]" title={run?.title}>
                  {run?.title ?? 'New conversation'}
                </h1>
                <button aria-label="Rename" onClick={() => setEditing(true)} className="shrink-0 rounded-md p-1 text-muted hover:bg-surface-2 hover:text-ink">
                  <Pencil className="h-4 w-4" />
                </button>
              </>
            )}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Button variant="secondary" size="lg" iconOnly aria-label="Export conversation" title="Export conversation" onClick={exportChat}>
            <Share className="h-[18px] w-[18px]" />
          </Button>
          <Button variant="primary" size="lg" icon={status === 'stopped' || status === 'failed' ? RotateCcw : Play} disabled={busy} onClick={start}>
            {status === 'stopped' || status === 'failed' ? 'Retry' : status === 'done' ? 'Run again' : 'Run'}
          </Button>
          <Button variant="secondary" size="lg" icon={Square} disabled={!busy} onClick={stop}>
            Stop
          </Button>
        </div>
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-2">
            <Badge tone="blue" icon={mode === 'chat' ? MessageSquare : Layers} className="py-1">
              {mode === 'chat' ? 'Chat' : 'Multi-Agent'}
            </Badge>
            <Badge tone="green" icon={MonitorCheck} className="py-1">
              Local (Offline)
            </Badge>
            <Badge tone="outline" icon={Clock} className="tabular py-1">
              Run Time: {fmtDuration(elapsed)}
            </Badge>
      </div>
    </div>
  )
}

function Thread(): JSX.Element {
  const messages = useRun((s) => s.messages)
  const runs = useRun((s) => s.runs)
  const scroller = useRef<HTMLDivElement>(null)
  const last = messages[messages.length - 1]
  const lastRun = last?.runId ? runs[last.runId] : undefined

  // Start at the newest message.
  useEffect(() => {
    const el = scroller.current
    if (el) el.scrollTop = el.scrollHeight
  }, [])

  // A new message always scrolls into view.
  useEffect(() => {
    const el = scroller.current
    if (el) el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
  }, [messages.length])

  // Keep pinned to the bottom while content streams, unless the user scrolled up.
  useEffect(() => {
    const el = scroller.current
    if (!el) return
    if (el.scrollHeight - el.scrollTop - el.clientHeight < 240) el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
  }, [last?.content.length, lastRun?.artifacts.length])

  // Always bring an approval checkpoint into view.
  const awaiting = Object.values(runs).some((r) => r.status === 'awaiting')
  useEffect(() => {
    if (awaiting) scroller.current?.querySelector('[data-approval]')?.scrollIntoView({ behavior: 'smooth', block: 'center' })
  }, [awaiting])

  return (
    <div ref={scroller} className="min-h-0 flex-1 space-y-5 overflow-y-auto px-5 py-5 xl:px-6">
      {messages.length === 0 && <EmptyTasks />}
      {messages.map((m) => (m.role === 'user' ? <UserMessage key={m.id} m={m} /> : <AssistantMessage key={m.id} m={m} />))}
    </div>
  )
}

function UserMessage({ m }: { m: Message }): JSX.Element {
  return (
    <div className="flex animate-fade-in items-start gap-3">
      <span className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full bg-surface-3 text-ink/70">
        <User className="h-5 w-5" strokeWidth={1.7} />
      </span>
      <div className="min-w-0 flex-1 rounded-2xl bg-surface-2 px-4 py-3">
        <div className="flex gap-4">
          <p className="flex-1 whitespace-pre-wrap text-[14px]">{m.content}</p>
          <span className="shrink-0 pt-0.5 text-[12px] text-muted">{m.time}</span>
        </div>
        {m.attachments && m.attachments.length > 0 && (
          <div className="mt-2 flex flex-wrap gap-1.5">
            {m.attachments.map((a) => (
              <span key={a} className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-surface px-2 py-0.5 text-[12px] text-muted">
                <Paperclip className="h-3 w-3" />
                {a}
              </span>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}

function AssistantMessage({ m }: { m: Message }): JSX.Element {
  const modelLabel = useModelLabel()
  const run = useRun((s) => (m.runId ? s.runs[m.runId] : undefined))
  const streaming = m.target !== undefined
  const pendingArtifacts = run ? run.steps.filter((s) => s.produces && s.status !== 'done').length : 0
  return (
    <div className="flex animate-fade-in items-start gap-3">
      <span className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full bg-brand-soft">
        <Logo className="h-6 w-6" />
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-2">
          <span className="text-[14.5px] font-semibold">Orqis</span>
          {m.routedTo && (
            <Badge tone="gray" icon={Route} className="py-0.5 text-[11.5px]">
              <span title={m.routedTo.reason}>{modelLabel(m.routedTo.modelId)}</span>
            </Badge>
          )}
          <span className="ml-auto text-[12px] text-muted">{m.time}</span>
        </div>
        <div className={streaming ? 'caret prose-chat mt-1 text-[14px]' : 'prose-chat mt-1 text-[14px]'}>
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.content}</ReactMarkdown>
        </div>
        {run && !streaming && (
          <>
            <ExecutionPlan run={run} />
            {(run.artifacts.length > 0 || pendingArtifacts > 0) && <ArtifactsCard artifacts={run.artifacts} pending={pendingArtifacts} />}
          </>
        )}
      </div>
    </div>
  )
}

const TASK_SUGGESTIONS = [
  'Analyse sales.csv: find the fastest-growing regions, chart monthly revenue per region as trend.png and write a short report to report.md',
  'Read the files in my workspace and write a one-page overview of what they contain to overview.md',
  'Check data.csv for missing values and duplicates, and save a cleaned copy as data_clean.csv'
]

/** Empty autonomous view (live engine): explain what agents do and offer example tasks. */
function EmptyTasks(): JSX.Element {
  const roots = useTools((s) => s.info?.roots ?? [])
  const setPage = useApp((s) => s.setPage)
  const connected = roots.filter((r) => !r.builtin)
  return (
    <div className="flex flex-col items-center px-6 py-10 text-center">
      <Logo className="h-11 w-11" />
      <h2 className="mt-3 text-[19px] font-semibold tracking-[-0.015em]">Give the agents a task</h2>
      <p className="mt-1 max-w-[460px] text-[13px] text-muted">
        A planner splits it into steps, specialised agents do each one with tools, and you approve anything that writes files.
      </p>
      <p className="mt-2 text-[12.5px] text-muted">
        {connected.length ? (
          <>Working folder: <span className="font-medium text-ink">{connected[0].label}</span></>
        ) : (
          <>
            No folder connected yet: agents will use Orqis scratch.{' '}
            <button className="font-medium text-brand-ink hover:underline" onClick={() => setPage('tools')}>
              Connect a folder
            </button>
          </>
        )}
      </p>
      <div className="mt-5 flex max-w-[600px] flex-col gap-2">
        {TASK_SUGGESTIONS.map((t) => (
          <button key={t} onClick={() => void startRun(t)} className="rounded-xl border border-line px-4 py-2.5 text-left text-[13px] hover:border-brand/40 hover:bg-brand-soft/40">
            {t}
          </button>
        ))}
      </div>
    </div>
  )
}
