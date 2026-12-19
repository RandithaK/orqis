import { useEffect, useRef, useState } from 'react'
import { Bot, Brain, FolderOpen, FolderPlus, ImageIcon, MessageSquare, Paperclip, SendHorizontal, Square, Wrench, X } from 'lucide-react'
import { Segmented } from '@/components/ui'
import { MODELS } from '@/data/mock'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useChat, type PendingAttachment } from '@/store/chat'
import { useConnection } from '@/store/connection'
import { SIZES, sizeFor, useImages, type SizeId } from '@/store/images'
import { useModels } from '@/store/models'
import { startRun } from '@/store/liveRuns'
import { useProjects } from '@/store/projects'
import { useRun } from '@/store/run'

const MAX_TEXT_BYTES = 200_000
const TEXT_EXT = /\.(txt|md|markdown|csv|tsv|json|jsonl|ya?ml|toml|ini|log|xml|html?|css|js|jsx|ts|tsx|py|ipynb|r|sql|sh|ps1|bat|c|h|cpp|hpp|cs|java|kt|go|rs|rb|php|swift|tex|bib)$/i

interface Pending {
  name: string
  content?: string
}

/** Read a text file for chat. Binary or very large files are refused (tools arrive in milestone 4). */
async function readTextFile(file: File): Promise<PendingAttachment | string> {
  if (!TEXT_EXT.test(file.name) && !file.type.startsWith('text/')) return `${file.name} isn't a text file. Chat can read text, Markdown, CSV, JSON and code files.`
  if (file.size > MAX_TEXT_BYTES) return `${file.name} is ${(file.size / 1024).toFixed(0)} KB; chat attachments are limited to ${MAX_TEXT_BYTES / 1000} KB.`
  return { name: file.name, content: await file.text() }
}

export function Composer(): JSX.Element {
  const [text, setText] = useState('')
  const [files, setFiles] = useState<Pending[]>([])
  const fileRef = useRef<HTMLInputElement>(null)
  const folderRef = useRef<HTMLInputElement>(null)
  const mode = useRun((s) => s.mode)
  const setMode = useRun((s) => s.setMode)
  const live = useConnection((s) => s.status === 'live')
  const liveChat = live && mode === 'chat'
  const imageMode = live && mode === 'image'
  const toast = useApp((s) => s.toast)
  const setPage = useApp((s) => s.setPage)
  const imagesReady = useImages((s) => s.status?.ready ?? false)
  const pick = useImages((s) => s.pick)
  // Image mode needs the engine; back to chat when it goes away.
  useEffect(() => {
    if (!live && mode === 'image') setMode('chat')
  }, [live, mode, setMode])

  const demoModel = useRun((s) => s.modelChoice)
  const setDemoModel = useRun((s) => s.setModelChoice)
  const chatModel = useChat((s) => s.model)
  const setChatModel = useChat((s) => s.setModel)
  const thinking = useChat((s) => s.thinking)
  const setThinking = useChat((s) => s.setThinking)
  const toolsOn = useChat((s) => s.tools)
  const setToolsOn = useChat((s) => s.setTools)
  const streaming = useChat((s) => s.activeMessageId !== null)
  const streamingImage = useChat((s) => !!s.messages.find((m) => m.id === s.activeMessageId)?.route_reason?.startsWith('Image'))
  const liveModels = useModels((s) => s.models).filter((m) => m.installed)

  const submit = async (): Promise<void> => {
    const t = text.trim()
    if (!t) return
    const withContent = files.filter((f): f is PendingAttachment => f.content !== undefined)
    if (imageMode) {
      if (streaming) return
      if (!imagesReady) {
        toast('Set up image generation first (one click on the Images page).', 'error')
        return setPage('images')
      }
      const status = useImages.getState().status
      const model = status?.models.find((m) => m.id === (pick.model ?? status.default_model))
      const size = sizeFor(pick.size, model)
      if (!(await useChat.getState().sendImage(t, { model: model?.id ?? null, width: size.w, height: size.h }))) return
    } else if (liveChat) {
      if (streaming) return
      const ok = await useChat.getState().send(t, withContent)
      if (!ok) return
    } else if (live) {
      if (!(await startRun(t, withContent))) return
    } else {
      useRun.getState().send(t, files.map((f) => f.name))
    }
    setText('')
    setFiles([])
  }

  const addFiles = async (list: FileList | null, folder = false): Promise<void> => {
    if (!list?.length) return
    if (folder) {
      const root = (list[0] as File & { webkitRelativePath: string }).webkitRelativePath.split('/')[0]
      setFiles((f) => [...f, { name: `${root}/ (${list.length} files)` }])
      return
    }
    if (!live) {
      setFiles((f) => [...f, ...Array.from(list).map((x) => ({ name: x.name }))])
      return
    }
    for (const file of Array.from(list)) {
      const r = await readTextFile(file)
      if (typeof r === 'string') toast(r, 'error')
      else setFiles((f) => [...f, r])
    }
  }

  return (
    <div className="px-5 pb-4 pt-2 xl:px-6 xl:pb-5">
      <div className="rounded-2xl border border-line bg-surface shadow-card focus-within:border-brand/50 focus-within:ring-4 focus-within:ring-brand/10">
        {files.length > 0 && (
          <div className="flex flex-wrap gap-1.5 px-3 pt-3">
            {files.map((f, i) => (
              <span key={`${f.name}-${i}`} className="inline-flex items-center gap-1.5 rounded-lg bg-surface-2 py-1 pl-2.5 pr-1 text-[12px]">
                <Paperclip className="h-3 w-3 text-muted" />
                {f.name}
                {f.content !== undefined && <span className="text-faint">{(f.content.length / 1000).toFixed(1)}k chars</span>}
                <button aria-label={`Remove ${f.name}`} onClick={() => setFiles(files.filter((_, j) => j !== i))} className="rounded p-0.5 text-muted hover:bg-surface-3 hover:text-ink">
                  <X className="h-3 w-3" />
                </button>
              </span>
            ))}
          </div>
        )}
        <div className="flex items-end gap-2 p-2">
          {imageMode ? (
            <span className="flex h-10 w-10 items-center justify-center text-brand" aria-hidden>
              <ImageIcon className="h-[19px] w-[19px]" />
            </span>
          ) : (
            <button
              onClick={() => fileRef.current?.click()}
              className="flex h-10 w-10 items-center justify-center rounded-xl text-muted hover:bg-surface-2 hover:text-ink"
              aria-label="Attach files"
              title={liveChat ? 'Attach text files (their contents are sent to the model)' : 'Attach files'}
            >
              <Paperclip className="h-[19px] w-[19px]" />
            </button>
          )}
          {!live && (
            <button onClick={() => folderRef.current?.click()} className="flex h-10 w-10 items-center justify-center rounded-xl text-muted hover:bg-surface-2 hover:text-ink" aria-label="Attach folder" title="Attach folder">
              <FolderPlus className="h-[19px] w-[19px]" />
            </button>
          )}
          <input ref={fileRef} type="file" multiple hidden onChange={(e) => void addFiles(e.target.files).finally(() => (e.target.value = ''))} />
          <input
            ref={folderRef}
            type="file"
            hidden
            onChange={(e) => void addFiles(e.target.files, true).finally(() => (e.target.value = ''))}
            {...({ webkitdirectory: '' } as Record<string, string>)}
          />
          <textarea
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                void submit()
              }
            }}
            rows={1}
            placeholder={mode === 'chat' ? 'Ask anything…' : mode === 'image' ? 'Describe the image you want…' : 'Assign another task…'}
            className="max-h-40 min-h-10 flex-1 resize-none bg-transparent px-1 py-2.5 text-[14px] placeholder:text-faint focus:outline-none"
            style={{ height: Math.min(160, 40 + Math.max(0, text.split('\n').length - 1) * 20), overflowY: text.split('\n').length > 6 ? 'auto' : 'hidden' }}
          />
          {(liveChat || imageMode) && streaming ? (
            <button
              onClick={() => void (streamingImage ? useImages.getState().cancel() : useChat.getState().cancel())}
              className="flex h-10 w-11 items-center justify-center rounded-xl border border-line bg-surface text-ink transition-colors hover:bg-surface-2"
              aria-label="Stop generating"
              title="Stop generating"
            >
              <Square className="h-4 w-4 fill-current" />
            </button>
          ) : (
            <button
              onClick={() => void submit()}
              disabled={!text.trim()}
              className={cn('flex h-10 w-11 items-center justify-center rounded-xl bg-brand text-on-brand transition-colors hover:bg-brand-strong disabled:opacity-40')}
              aria-label="Send"
            >
              <SendHorizontal className="h-[18px] w-[18px]" />
            </button>
          )}
        </div>
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-2 px-1">
        <Segmented
          size="sm"
          value={mode}
          onChange={setMode}
          options={[
            { id: 'chat', label: 'Chat', icon: MessageSquare },
            { id: 'autonomous', label: 'Autonomous', icon: Bot },
            ...(live ? [{ id: 'image' as const, label: 'Image', icon: ImageIcon }] : [])
          ]}
        />
        {live && <ProjectPicker />}
        {(liveChat || !live) && (
        <label className="flex items-center gap-1.5 text-[12px] text-muted">
          <span className="hidden xl:inline">Model</span>
          <select
            value={liveChat ? chatModel : demoModel}
            onChange={(e) => (liveChat ? setChatModel(e.target.value) : setDemoModel(e.target.value))}
            className="rounded-lg border border-line bg-surface px-2 py-1 text-[12px] text-ink focus:outline-none"
          >
            <option value="auto">Auto (routed)</option>
            {liveChat
              ? liveModels.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}
                  </option>
                ))
              : MODELS.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}
                  </option>
                ))}
          </select>
        </label>
        )}
        {liveChat && (
          <button
            onClick={() => setThinking(!thinking)}
            aria-pressed={thinking}
            title="Let the model reason step by step before answering (slower, better for hard questions)"
            className={cn(
              'inline-flex items-center gap-1.5 rounded-lg border px-2 py-1 text-[12px] font-medium transition-colors',
              thinking ? 'border-brand/40 bg-brand-soft text-brand-ink' : 'border-line text-muted hover:text-ink'
            )}
          >
            <Brain className="h-3.5 w-3.5" /> Think
          </button>
        )}
        {liveChat && (
          <button
            onClick={() => setToolsOn(!toolsOn)}
            aria-pressed={toolsOn}
            title="Let the model read and write files in your connected folders and run Python (permissions on the Tools page)"
            className={cn(
              'inline-flex items-center gap-1.5 rounded-lg border px-2 py-1 text-[12px] font-medium transition-colors',
              toolsOn ? 'border-brand/40 bg-brand-soft text-brand-ink' : 'border-line text-muted hover:text-ink'
            )}
          >
            <Wrench className="h-3.5 w-3.5" /> Tools
          </button>
        )}
        {imageMode && <ImageOptions />}
        {live && mode === 'autonomous' && <span className="text-[11.5px] text-faint">Agents plan the work and use your Tools settings</span>}
        <span className="ml-auto hidden text-[11.5px] text-faint xl:inline">Enter to send · Shift+Enter for a new line</span>
      </div>
    </div>
  )
}

/** Which project new chats and tasks go into. An open chat keeps the project it was started in. */
function ProjectPicker(): JSX.Element | null {
  const projects = useProjects((s) => s.projects)
  const activeId = useProjects((s) => s.activeId)
  const setActive = useProjects((s) => s.setActive)
  const mode = useRun((s) => s.mode)
  const openChat = useChat((s) => s.conversationId)
  if (!projects.length) return null
  const locked = mode !== 'autonomous' && openChat !== null
  const current = projects.find((p) => p.id === activeId)
  return (
    <label
      className="flex items-center gap-1.5 text-[12px] text-muted"
      title={
        locked
          ? `This chat ${current ? `belongs to “${current.name}”` : "isn't in a project"}. Start a new chat to use another project.`
          : "New chats and tasks use this project's folder, instructions and memory"
      }
    >
      <FolderOpen className="h-3.5 w-3.5" />
      <select
        value={activeId ?? ''}
        disabled={locked}
        onChange={(e) => setActive(e.target.value || null)}
        className={cn('max-w-[180px] rounded-lg border bg-surface px-2 py-1 text-[12px] text-ink focus:outline-none disabled:opacity-70', activeId ? 'border-brand/40' : 'border-line')}
      >
        <option value="">No project</option>
        {projects.map((p) => (
          <option key={p.id} value={p.id}>
            {p.name}
          </option>
        ))}
      </select>
    </label>
  )
}

/** Image mode: which image model and size; a setup shortcut until image generation is ready. */
function ImageOptions(): JSX.Element {
  const status = useImages((s) => s.status)
  const pick = useImages((s) => s.pick)
  const setPick = useImages((s) => s.setPick)
  const setPage = useApp((s) => s.setPage)
  if (!status?.ready)
    return (
      <button
        onClick={() => setPage('images')}
        className="inline-flex items-center gap-1.5 rounded-lg border border-warn/40 bg-warn-soft px-2 py-1 text-[12px] font-medium text-warn hover:underline"
      >
        <ImageIcon className="h-3.5 w-3.5" /> Set up image generation
      </button>
    )
  const installed = status.models.filter((m) => m.installed)
  const model = installed.find((m) => m.id === (pick.model ?? status.default_model)) ?? installed[0]
  const selectCls = 'rounded-lg border border-line bg-surface px-2 py-1 text-[12px] text-ink focus:outline-none'
  return (
    <>
      <label className="flex items-center gap-1.5 text-[12px] text-muted">
        <span className="hidden xl:inline">Model</span>
        <select value={pick.model ?? status.default_model ?? ''} onChange={(e) => setPick({ model: e.target.value })} className={selectCls}>
          {installed.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name}
            </option>
          ))}
        </select>
      </label>
      <label className="flex items-center gap-1.5 text-[12px] text-muted">
        <span className="hidden xl:inline">Size</span>
        <select value={pick.size} onChange={(e) => setPick({ size: e.target.value as SizeId })} className={selectCls}>
          {SIZES.map((s) => {
            const d = sizeFor(s.id, model)
            return (
              <option key={s.id} value={s.id}>
                {s.label} · {d.w}×{d.h}
              </option>
            )
          })}
        </select>
      </label>
    </>
  )
}
