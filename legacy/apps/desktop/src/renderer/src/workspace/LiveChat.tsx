import { useEffect, useRef, useState, type ReactNode } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { AlertTriangle, Brain, ChevronDown, ChevronRight, Clock, Download, Loader2, PanelRightClose, PanelRightOpen, Paperclip, Pencil, Route, SquarePen, Zap } from 'lucide-react'
import { Badge, Card, CardHeader, IconButton } from '@/components/ui'
import { downloadText } from '@/lib/util'
import { useApp } from '@/store/app'
import { useChat, type LiveMessage } from '@/store/chat'
import { useImages } from '@/store/images'
import { useModels } from '@/store/models'
import { ToolCalls } from './ToolCalls'

const useModelName = (): ((id: string | null) => string) => {
  const models = useModels((s) => s.models)
  return (id) => (id ? models.find((m) => m.id === id)?.name ?? id : '')
}

export function LiveChatHeader(): JSX.Element {
  const title = useChat((s) => s.title)
  const messages = useChat((s) => s.messages)
  const streaming = useChat((s) => s.activeMessageId !== null)
  const { rename, newChat } = useChat.getState()
  const toast = useApp((s) => s.toast)
  const name = useModelName()
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState(title)
  useEffect(() => setDraft(title), [title])

  const exportChat = (): void => {
    const md = messages
      .map((m) => `**${m.role === 'user' ? 'You' : `Orqis (${name(m.model_id)})`}**\n\n${m.content}${m.status === 'cancelled' ? '\n\n_(stopped)_' : ''}`)
      .join('\n\n---\n\n')
    downloadText(`${title.replace(/[^\w-]+/g, '_') || 'chat'}.md`, `# ${title}\n\n${md}\n`, 'text/markdown')
    toast('Conversation exported as Markdown')
  }

  const commit = (): void => {
    setEditing(false)
    if (draft.trim() && draft.trim() !== title) void rename(draft.trim())
  }

  return (
    <WorkspaceHeader
      title={
        editing ? (
          <input
            autoFocus
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onBlur={commit}
            onKeyDown={(e) => e.key === 'Enter' && commit()}
            className="w-full max-w-[520px] rounded-lg border border-line bg-surface px-2 py-0.5 text-[15px] font-semibold focus:outline-none focus:ring-2 focus:ring-brand/20"
          />
        ) : (
          <button
            disabled={!messages.length}
            onClick={() => setEditing(true)}
            title={messages.length ? 'Rename' : undefined}
            className="group flex min-w-0 items-center gap-2 rounded-lg px-2 py-1 text-left enabled:hover:bg-surface-2"
          >
            <h1 className="truncate text-[15px] font-semibold tracking-[-0.01em]">{messages.length ? title : 'New chat'}</h1>
            {messages.length > 0 && <Pencil className="h-3.5 w-3.5 shrink-0 text-faint opacity-0 group-hover:opacity-100" />}
          </button>
        )
      }
    >
      <IconButton icon={Download} label="Export as Markdown" disabled={!messages.length} onClick={exportChat} />
      <IconButton icon={SquarePen} label="New chat" disabled={streaming || !messages.length} onClick={newChat} />
    </WorkspaceHeader>
  )
}

/** Shared slim header for the chat and task views: title on the left, icon actions and the details-panel toggle on the right. */
export function WorkspaceHeader({ title, children }: { title: ReactNode; children?: ReactNode }): JSX.Element {
  const sidePanel = useApp((s) => s.sidePanel)
  const toggle = useApp((s) => s.toggleSidePanel)
  return (
    <div className="flex h-14 shrink-0 items-center gap-2 px-3 xl:px-4">
      <div className="flex min-w-0 flex-1 items-center">{title}</div>
      <div className="flex shrink-0 items-center gap-1">
        {children}
        <IconButton icon={sidePanel ? PanelRightClose : PanelRightOpen} label={sidePanel ? 'Hide details' : 'Show details'} onClick={toggle} />
      </div>
    </div>
  )
}

export function LiveChatThread(): JSX.Element {
  const messages = useChat((s) => s.messages)
  const scroller = useRef<HTMLDivElement>(null)
  const last = messages[messages.length - 1]

  useEffect(() => {
    const el = scroller.current
    if (el) el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
  }, [messages.length])
  useEffect(() => {
    const el = scroller.current
    if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 200) el.scrollTop = el.scrollHeight
  }, [last?.content.length, last?.reasoning.length])

  if (!messages.length) return <EmptyChat />
  return (
    <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto px-5 py-4 xl:px-6">
      <div className="mx-auto max-w-[780px] space-y-6">
        {messages.map((m) => (m.role === 'user' ? <UserBubble key={m.id} m={m} /> : <AssistantReply key={m.id} m={m} />))}
      </div>
    </div>
  )
}

function EmptyChat(): JSX.Element {
  return (
    <div className="flex min-h-0 flex-1 items-center justify-center px-6">
      <h2 className="text-[24px] font-semibold tracking-[-0.02em]">What can I help with?</h2>
    </div>
  )
}

function UserBubble({ m }: { m: LiveMessage }): JSX.Element {
  return (
    <div className="flex animate-fade-in justify-end">
      <div className="max-w-[80%] rounded-2xl rounded-br-md bg-surface-2 px-4 py-2.5">
        <p className="whitespace-pre-wrap text-[14px]">{m.content}</p>
        {m.attachments && m.attachments.length > 0 && (
          <div className="mt-2 flex flex-wrap gap-1.5">
            {m.attachments.map((a) => (
              <span key={a.name} className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-surface px-2 py-0.5 text-[12px] text-muted">
                <Paperclip className="h-3 w-3" />
                {a.name}
              </span>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}

function AssistantReply({ m }: { m: LiveMessage }): JSX.Element {
  const name = useModelName()
  const switching = useChat((s) => (s.switching?.messageId === m.id ? s.switching : null))
  const streaming = m.status === 'streaming'
  const [showThinking, setShowThinking] = useState(false)
  const s = m.stats
  const waiting = streaming && !m.content && !m.reasoning && !m.tool_calls?.length

  return (
    <div className="group animate-fade-in">
      <div className="min-w-0">
        {m.model_id && (
          <div className="flex items-center gap-1.5 text-[12px] text-faint" title={m.route_reason ?? undefined}>
            <Route className="h-3.5 w-3.5" />
            {name(m.model_id)}
          </div>
        )}

        {waiting && (
          <div className="mt-2 flex items-center gap-2 text-[13px] text-muted">
            <Loader2 className="h-4 w-4 animate-spin" />
            {switching
              ? `Loading ${name(switching.modelId)}${switching.evicted.length ? ` (unloaded ${switching.evicted.map(name).join(', ')} to make room)` : ''}…`
              : 'Working…'}
          </div>
        )}

        {m.reasoning && (
          <div className="mt-2">
            <button onClick={() => setShowThinking(!showThinking)} className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-muted hover:text-ink">
              {showThinking ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
              <Brain className="h-3.5 w-3.5" />
              {streaming && !m.content ? 'Thinking…' : `Thought for ~${Math.max(1, Math.round(m.reasoning.length / 3.5)).toLocaleString()} tokens`}
            </button>
            {(showThinking || (streaming && !m.content)) && (
              <div className="mt-1.5 max-h-64 overflow-y-auto whitespace-pre-wrap rounded-xl border-l-2 border-line bg-surface-2/60 px-3 py-2 text-[12.5px] leading-relaxed text-muted">{m.reasoning}</div>
            )}
          </div>
        )}

        {!!m.tool_calls?.length && <ToolCalls calls={m.tool_calls} messageId={m.id} />}
        {streaming && m.route_reason?.startsWith('Image') && <ImageProgress />}

        {m.content && (
          <div className={streaming ? 'caret prose-chat mt-1.5 text-[14px]' : 'prose-chat mt-1.5 text-[14px]'}>
            <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.content}</ReactMarkdown>
          </div>
        )}

        {m.status === 'cancelled' && <p className="mt-2 text-[12px] italic text-muted">Stopped{m.content ? '' : ' before any text was generated'}.</p>}
        {m.status === 'error' && (
          <div className="mt-2 flex items-start gap-2 rounded-lg bg-danger-soft px-3 py-2 text-[12.5px] text-danger">
            <AlertTriangle className="mt-px h-4 w-4 shrink-0" />
            <span className="whitespace-pre-wrap">{m.error}</span>
          </div>
        )}

        {s && !streaming && (
          <div className="tabular mt-2 flex flex-wrap gap-x-3 text-[11.5px] text-faint opacity-0 transition-opacity group-hover:opacity-100">
            {s.ttft_ms != null && <span>{Math.round(s.ttft_ms)} ms to first token</span>}
            {s.tok_s != null && <span>{s.tok_s.toFixed(0)} tok/s</span>}
            {s.completion_tokens != null && <span>{s.completion_tokens} tokens</span>}
            {!!s.switch_s && s.switch_s > 0.05 && <span>model switch {s.switch_s.toFixed(1)}s</span>}
            {!!m.tool_calls?.length && <span>{m.tool_calls.length} tool call{m.tool_calls.length > 1 ? 's' : ''}</span>}
          </div>
        )}
      </div>
    </div>
  )
}

/** Right-hand panel in live chat mode: routing and performance for this conversation. */
export function ChatInfoPanel(): JSX.Element {
  const messages = useChat((s) => s.messages)
  const thinking = useChat((s) => s.thinking)
  const model = useChat((s) => s.model)
  const models = useModels((s) => s.models)
  const name = useModelName()
  const replies = messages.filter((m) => m.role === 'assistant')
  const last = replies[replies.length - 1]
  const s = [...replies].reverse().find((m) => m.stats)?.stats
  const lastModel = last?.model_id ? models.find((x) => x.id === last.model_id) : undefined
  const usedChars = messages.reduce((n, m) => n + m.content.length + (m.attachments?.reduce((k, a) => k + (a.content?.length ?? 0), 0) ?? 0), 0)
  const usedTokens = Math.round(usedChars / 3.5)
  const switches = replies.filter((m) => (m.stats?.switch_s ?? 0) > 0.05).length

  const Row = ({ k, v }: { k: string; v: string }): JSX.Element => (
    <div className="flex justify-between gap-3 py-1 text-[13px]">
      <span className="text-muted">{k}</span>
      <span className="tabular truncate text-right font-medium">{v}</span>
    </div>
  )

  return (
    <Card className="flex min-h-0 flex-col">
      <CardHeader icon={Zap} title="Conversation" action={last?.status === 'streaming' ? <Badge tone="green">Generating</Badge> : <Badge tone="gray">Idle</Badge>} />
      <div className="min-h-0 flex-1 overflow-y-auto px-5 pb-4 pt-3">
        <div className="mb-1 text-[11.5px] font-medium uppercase tracking-wider text-faint">Routing</div>
        <Row k="Model setting" v={model === 'auto' ? 'Auto' : name(model)} />
        <Row k="Last reply" v={last?.model_id ? name(last.model_id) : '—'} />
        {last?.route_reason && <p className="pb-1 text-[12px] text-muted">{last.route_reason}</p>}
        <Row k="Thinking" v={thinking ? 'On' : 'Off'} />
        <Row k="Model switches" v={`${switches} of ${replies.length} replies`} />
        <div className="mb-1 mt-3 text-[11.5px] font-medium uppercase tracking-wider text-faint">Last reply</div>
        <Row k="First token" v={s?.ttft_ms != null ? `${Math.round(s.ttft_ms)} ms` : '—'} />
        <Row k="Speed" v={s?.tok_s != null ? `${s.tok_s.toFixed(1)} tok/s` : '—'} />
        <Row k="Tokens" v={s?.completion_tokens != null ? String(s.completion_tokens) : '—'} />
        <Row k="Switch time" v={s?.switch_s ? `${s.switch_s.toFixed(1)}s` : '—'} />
        <div className="mb-1 mt-3 text-[11.5px] font-medium uppercase tracking-wider text-faint">Context</div>
        <Row k="Conversation size" v={`~${usedTokens.toLocaleString()} tokens`} />
        {lastModel && <Row k={`${lastModel.name} window`} v={`${lastModel.ctx.toLocaleString()} tokens`} />}
        {lastModel && usedTokens > lastModel.ctx * 0.6 && (
          <p className="mt-1 flex items-start gap-1.5 text-[12px] text-warn">
            <Clock className="mt-px h-3.5 w-3.5 shrink-0" /> Older messages are left out once the conversation outgrows the window.
          </p>
        )}
      </div>
    </Card>
  )
}

function ImageProgress(): JSX.Element | null {
  const active = useImages((s) => s.status?.active)
  if (!active) return null
  return (
    <div className="mt-2 flex items-center gap-2 text-[12.5px] text-muted">
      <Loader2 className="h-3.5 w-3.5 animate-spin" />
      {active.phase === 'optimizing'
        ? 'Optimizing the image model for your GPU (once, about 30 s)…'
        : active.phase === 'loading'
          ? 'Loading the image model (the first image takes a few seconds)…'
          : `Step ${active.step} of ${active.steps}`}
    </div>
  )
}
