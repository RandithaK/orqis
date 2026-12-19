import { useEffect, useRef, useState } from 'react'
import { ArrowUp, Bot, Brain, FolderOpen, FolderPlus, ImageIcon, MessageSquare, Paperclip, Plus, Square, Wrench, X, type LucideIcon } from 'lucide-react'
import { Dropdown, MenuItem, MenuSeparator, Select } from '@/components/ui'
import { MODELS } from '@/data/mock'
import { useApp } from '@/store/app'
import { useChat, type PendingAttachment } from '@/store/chat'
import { useConnection } from '@/store/connection'
import { SIZES, sizeFor, useImages } from '@/store/images'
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

  const modeOptions = [
    { id: 'chat' as const, label: 'Chat', icon: MessageSquare, hint: 'Talk to your local models' },
    { id: 'autonomous' as const, label: 'Agents', icon: Bot, hint: 'Plan and run a multi-step task' },
    ...(live ? [{ id: 'image' as const, label: 'Image', icon: ImageIcon, hint: 'Generate an image' }] : [])
  ]
  const modelOptions = [
    { id: 'auto', label: 'Auto', hint: 'Orqis picks the best model per message' },
    ...(liveChat ? liveModels.map((m) => ({ id: m.id, label: m.name })) : MODELS.map((m) => ({ id: m.id, label: m.name })))
  ]

  return (
    <div className="px-5 pb-4 pt-2 xl:px-6">
      <div className="mx-auto max-w-[780px] rounded-2xl border border-line bg-surface shadow-card focus-within:border-brand/50 focus-within:ring-4 focus-within:ring-brand/10">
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
          aria-label="Message"
          placeholder={mode === 'chat' ? 'Ask anything…' : mode === 'image' ? 'Describe the image you want…' : 'Describe a task for the agents…'}
          className="block w-full resize-none bg-transparent px-4 pt-3.5 text-[14px] placeholder:text-faint focus:outline-none"
          style={{ height: Math.min(180, 44 + Math.max(0, text.split('\n').length - 1) * 20), overflowY: text.split('\n').length > 7 ? 'auto' : 'hidden' }}
        />
        <div className="flex items-center gap-0.5 px-2 pb-2">
          {!imageMode && (
            <Dropdown side="top" width={240} label="Add files and options" title="Add files and options" trigger={<Plus className="h-[18px] w-[18px]" />} triggerClassName="w-8 justify-center px-0">
              {(close) => (
                <>
                  <MenuItem
                    icon={Paperclip}
                    hint={liveChat ? 'Text, Markdown, CSV, JSON or code' : undefined}
                    onClick={() => {
                      close()
                      fileRef.current?.click()
                    }}
                  >
                    Attach files
                  </MenuItem>
                  {!live && (
                    <MenuItem
                      icon={FolderPlus}
                      onClick={() => {
                        close()
                        folderRef.current?.click()
                      }}
                    >
                      Attach folder
                    </MenuItem>
                  )}
                  {liveChat && (
                    <>
                      <MenuSeparator />
                      <MenuItem icon={Brain} checked={thinking} hint="Reason step by step first (slower)" onClick={() => setThinking(!thinking)}>
                        Think
                      </MenuItem>
                      <MenuItem icon={Wrench} checked={toolsOn} hint="Use your folders and run Python" onClick={() => setToolsOn(!toolsOn)}>
                        Tools
                      </MenuItem>
                    </>
                  )}
                </>
              )}
            </Dropdown>
          )}
          <Select label="Mode" value={mode} onChange={setMode} options={modeOptions} width={250} />
          {live && <ProjectPicker />}
          {(liveChat || !live) && (
            <Select
              label="Model"
              value={liveChat ? chatModel : demoModel}
              onChange={(v) => (liveChat ? setChatModel(v) : setDemoModel(v))}
              options={modelOptions}
              width={250}
            />
          )}
          {imageMode && <ImageOptions />}
          {liveChat && thinking && <ActiveChip icon={Brain} label="Think" onRemove={() => setThinking(false)} />}
          {liveChat && toolsOn && <ActiveChip icon={Wrench} label="Tools" onRemove={() => setToolsOn(false)} />}
          <div className="flex-1" />
          {(liveChat || imageMode) && streaming ? (
            <button
              onClick={() => void (streamingImage ? useImages.getState().cancel() : useChat.getState().cancel())}
              className="flex h-8 w-8 items-center justify-center rounded-full bg-ink text-surface transition-opacity hover:opacity-85"
              aria-label="Stop generating"
              title="Stop generating"
            >
              <Square className="h-3 w-3 fill-current" />
            </button>
          ) : (
            <button
              onClick={() => void submit()}
              disabled={!text.trim()}
              className="flex h-8 w-8 items-center justify-center rounded-full bg-brand text-on-brand transition-colors hover:bg-brand-strong disabled:bg-surface-3 disabled:text-faint"
              aria-label="Send"
              title="Send (Enter)"
            >
              <ArrowUp className="h-[18px] w-[18px]" strokeWidth={2.2} />
            </button>
          )}
        </div>
      </div>
    </div>
  )
}

/** A small pill showing an option that is switched on, with a one-click off. */
function ActiveChip({ icon: Icon, label, onRemove }: { icon: LucideIcon; label: string; onRemove: () => void }): JSX.Element {
  return (
    <span className="ml-1 inline-flex h-7 items-center gap-1 rounded-full bg-brand-soft pl-2.5 pr-1 text-[12px] font-medium text-brand-ink">
      <Icon className="h-3.5 w-3.5" />
      {label}
      <button aria-label={`Turn off ${label}`} onClick={onRemove} className="rounded-full p-0.5 hover:bg-brand/15">
        <X className="h-3 w-3" />
      </button>
    </span>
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
    <Select
      label="Project"
      icon={FolderOpen}
      value={activeId ?? ''}
      disabled={locked}
      onChange={(v) => setActive(v || null)}
      width={240}
      title={
        locked
          ? `This chat ${current ? `belongs to “${current.name}”` : "isn't in a project"}. Start a new chat to use another project.`
          : "New chats and tasks use this project's folder, instructions and memory"
      }
      options={[{ id: '', label: 'No project' }, ...projects.map((p) => ({ id: p.id, label: p.name }))]}
    />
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
  return (
    <>
      <Select
        label="Image model"
        value={pick.model ?? status.default_model ?? ''}
        onChange={(v) => setPick({ model: v })}
        options={installed.map((m) => ({ id: m.id, label: m.name }))}
      />
      <Select
        label="Size"
        value={pick.size}
        onChange={(v) => setPick({ size: v })}
        options={SIZES.map((s) => {
          const d = sizeFor(s.id, model)
          return { id: s.id, label: s.label, hint: `${d.w}×${d.h}` }
        })}
      />
    </>
  )
}
