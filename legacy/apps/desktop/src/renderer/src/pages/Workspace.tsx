import { useEffect, useRef, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { Download, Paperclip, Pencil, Play, RotateCcw, Route, Square } from 'lucide-react'
import { Button, IconButton } from '@/components/ui'
import { useModelLabel } from '@/lib/modelName'
import type { Message } from '@/data/types'
import { downloadText, fmtDuration } from '@/lib/util'
import { useApp } from '@/store/app'
import { useActiveRun, useRun } from '@/store/run'
import { ArtifactsCard } from '@/workspace/Artifacts'
import { Composer } from '@/workspace/Composer'
import { ExecutionPlan } from '@/workspace/ExecutionPlan'
import { LiveExecution, ModelResidency, RUN_BADGE, SystemResources } from '@/workspace/LivePanel'
import { ChatInfoPanel, LiveChatHeader, LiveChatThread, WorkspaceHeader } from '@/workspace/LiveChat'
import { useConnection } from '@/store/connection'
import { useTools } from '@/store/tools'

export function WorkspacePage(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  const mode = useRun((s) => s.mode)
  // Live chat has its own thread; agent runs (live or demo) render through the run store.
  const liveChat = live && mode !== 'autonomous'  // chat and image modes share the conversation thread
  const sidePanel = useApp((s) => s.sidePanel)
  return (
    <div className="flex h-full gap-4 pb-4 pr-4">
      <section className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-line bg-surface shadow-card">
        {liveChat ? <LiveChatHeader /> : <Header />}
        {liveChat ? <LiveChatThread /> : <Thread />}
        <Composer />
      </section>
      {sidePanel && (
        <aside className="flex w-[320px] shrink-0 animate-fade-in flex-col gap-4 overflow-y-auto xl:w-[360px]">
          <div className="flex min-h-[280px] flex-1 flex-col">{liveChat ? <ChatInfoPanel /> : <LiveExecution />}</div>
          <ModelResidency />
          <SystemResources />
        </aside>
      )}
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

  const statusLabel = status ? RUN_BADGE[status].label : null
  return (
    <WorkspaceHeader
      title={
        editing ? (
          <input
            autoFocus
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            onBlur={commit}
            onKeyDown={(e) => e.key === 'Enter' && commit()}
            className="w-full max-w-[520px] rounded-lg border border-line bg-surface px-2 py-0.5 text-[15px] font-semibold focus:outline-none focus:ring-2 focus:ring-brand/20"
          />
        ) : (
          <div className="flex min-w-0 items-center gap-2">
            <button
              disabled={!run}
              onClick={() => setEditing(true)}
              title={run ? 'Rename' : undefined}
              className="group flex min-w-0 items-center gap-2 rounded-lg px-2 py-1 text-left enabled:hover:bg-surface-2"
            >
              <h1 className="truncate text-[15px] font-semibold tracking-[-0.01em]">{run?.title ?? (mode === 'chat' ? 'New chat' : 'New task')}</h1>
              {run && <Pencil className="h-3.5 w-3.5 shrink-0 text-faint opacity-0 group-hover:opacity-100" />}
            </button>
            {statusLabel && (
              <span className="tabular shrink-0 text-[12px] text-muted">
                {statusLabel} · {fmtDuration(elapsed)}
              </span>
            )}
          </div>
        )
      }
    >
      <IconButton icon={Download} label="Export as Markdown" disabled={!messages.length} onClick={exportChat} />
      {busy ? (
        <Button variant="secondary" size="sm" icon={Square} onClick={stop}>
          Stop
        </Button>
      ) : (
        run && (
          <Button variant="secondary" size="sm" icon={status === 'stopped' || status === 'failed' ? RotateCcw : Play} onClick={start}>
            {status === 'stopped' || status === 'failed' ? 'Retry' : 'Run again'}
          </Button>
        )
      )}
    </WorkspaceHeader>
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
    <div ref={scroller} className="flex min-h-0 flex-1 flex-col overflow-y-auto px-5 py-4 xl:px-6">
      {messages.length === 0 ? (
        <EmptyTasks />
      ) : (
        <div className="mx-auto w-full max-w-[780px] space-y-6">
          {messages.map((m) => (m.role === 'user' ? <UserMessage key={m.id} m={m} /> : <AssistantMessage key={m.id} m={m} />))}
        </div>
      )}
    </div>
  )
}

function UserMessage({ m }: { m: Message }): JSX.Element {
  return (
    <div className="flex animate-fade-in justify-end">
      <div className="max-w-[80%] rounded-2xl rounded-br-md bg-surface-2 px-4 py-2.5" title={m.time}>
        <p className="whitespace-pre-wrap text-[14px]">{m.content}</p>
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
    <div className="animate-fade-in" title={m.time}>
      <div className="min-w-0">
        {m.routedTo && (
          <div className="flex items-center gap-1.5 text-[12px] text-faint" title={m.routedTo.reason}>
            <Route className="h-3.5 w-3.5" />
            {modelLabel(m.routedTo.modelId)}
          </div>
        )}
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

/** Empty autonomous view (live engine): a single prompt line plus the working folder. */
function EmptyTasks(): JSX.Element {
  const roots = useTools((s) => s.info?.roots ?? [])
  const setPage = useApp((s) => s.setPage)
  const connected = roots.filter((r) => !r.builtin)
  return (
    <div className="flex flex-1 flex-col items-center justify-center px-6 text-center">
      <h2 className="text-[24px] font-semibold tracking-[-0.02em]">What should the agents work on?</h2>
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
    </div>
  )
}
