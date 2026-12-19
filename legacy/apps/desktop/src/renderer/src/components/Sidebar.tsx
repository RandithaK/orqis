import { useState } from 'react'
import {
  Bot,
  Box,
  ChartColumn,
  ChevronRight,
  FolderClosed,
  History,
  ImageIcon,
  MessageSquareText,
  Mic,
  Network,
  Settings,
  SquarePen,
  Wrench,
  type LucideIcon
} from 'lucide-react'
import type { PageId } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useChat } from '@/store/chat'
import { useConnection } from '@/store/connection'
import { useRun } from '@/store/run'
import { Logo } from '@/components/Logo'

interface NavItem {
  id: PageId
  label: string
  icon: LucideIcon
}

const MAIN: NavItem[] = [
  { id: 'workspace', label: 'Chat', icon: MessageSquareText },
  { id: 'assistant', label: 'Assistant', icon: Mic },
  { id: 'images', label: 'Images', icon: ImageIcon },
  { id: 'projects', label: 'Projects', icon: FolderClosed },
  { id: 'history', label: 'History', icon: History }
]

/** Configuration and monitoring pages: tucked away until needed. */
const STUDIO: NavItem[] = [
  { id: 'models', label: 'Models', icon: Box },
  { id: 'agents', label: 'Agents', icon: Bot },
  { id: 'tools', label: 'Tools', icon: Wrench },
  { id: 'orchestration', label: 'Orchestration', icon: Network },
  { id: 'resources', label: 'Resources', icon: ChartColumn }
]

const STUDIO_KEY = 'orqis.nav.studio'

export function Sidebar(): JSX.Element {
  const page = useApp((s) => s.page)
  const setPage = useApp((s) => s.setPage)
  const status = useRun((s) => s.runs[s.activeRunId]?.status)
  const live = useConnection((s) => s.status === 'live')
  const streaming = useChat((s) => s.activeMessageId !== null)
  const [studioOpen, setStudioOpen] = useState(() => {
    try {
      return localStorage.getItem(STUDIO_KEY) === '1'
    } catch {
      return false
    }
  })
  const inStudio = STUDIO.some((n) => n.id === page)
  const showStudio = studioOpen || inStudio

  const toggleStudio = (): void => {
    const next = !showStudio
    setStudioOpen(next)
    try {
      localStorage.setItem(STUDIO_KEY, next ? '1' : '0')
    } catch {
      /* ignore */
    }
  }

  const newChat = (): void => {
    useRun.getState().setMode('chat')
    if (live) useChat.getState().newChat()
    setPage('workspace')
  }

  const item = (n: NavItem): JSX.Element => {
    const active = page === n.id
    return (
      <button
        key={n.id}
        onClick={() => setPage(n.id)}
        aria-current={active ? 'page' : undefined}
        className={cn(
          'group flex h-9 w-full items-center gap-3 rounded-lg px-3 text-[13.5px] transition-colors',
          active ? 'bg-surface-3/70 font-medium text-ink' : 'text-ink/80 hover:bg-surface-2 hover:text-ink'
        )}
      >
        <n.icon className={cn('h-[18px] w-[18px] shrink-0', active ? 'text-ink' : 'text-muted group-hover:text-ink')} strokeWidth={1.8} />
        <span className="flex-1 text-left">{n.label}</span>
        {n.id === 'workspace' && (status === 'running' || status === 'awaiting') && (
          <span className={cn('h-2 w-2 rounded-full', status === 'awaiting' ? 'bg-warn' : 'animate-pulse2 bg-brand')} aria-label={status === 'awaiting' ? 'Waiting for approval' : 'Task running'} />
        )}
      </button>
    )
  }

  return (
    <aside className="flex w-[220px] shrink-0 flex-col border-r border-line bg-surface/60 xl:w-[240px]">
      <div className="drag flex h-12 items-center gap-2 px-4">
        <Logo className="h-7 w-7 shrink-0" />
        <span className="text-[15px] font-semibold tracking-[-0.02em]">Orqis</span>
      </div>
      <div className="px-3 pb-2">
        <button
          onClick={newChat}
          disabled={streaming}
          className="flex h-9 w-full items-center gap-3 rounded-lg px-3 text-[13.5px] font-medium text-ink transition-colors hover:bg-surface-2 disabled:opacity-45"
        >
          <SquarePen className="h-[18px] w-[18px] shrink-0" strokeWidth={1.8} />
          New chat
        </button>
      </div>
      <nav className="flex-1 space-y-px overflow-y-auto px-3">
        {MAIN.map(item)}
        <button
          onClick={toggleStudio}
          aria-expanded={showStudio}
          className="mt-3 flex w-full items-center gap-1 rounded-md px-3 py-1 text-[11.5px] font-medium uppercase tracking-wider text-faint hover:text-muted"
        >
          Studio
          <ChevronRight className={cn('h-3.5 w-3.5 transition-transform', showStudio && 'rotate-90')} />
        </button>
        {showStudio && <div className="space-y-px">{STUDIO.map(item)}</div>}
      </nav>
      <div className="space-y-px p-3">
        {item({ id: 'settings', label: 'Settings', icon: Settings })}
        <EngineStatus />
      </div>
    </aside>
  )
}

/** One quiet line: green dot when connected, a short notice otherwise. */
function EngineStatus(): JSX.Element {
  const status = useConnection((s) => s.status)
  const label = { live: 'Running locally', connecting: 'Connecting…', demo: 'Engine offline · demo data' }[status]
  return (
    <div className="flex items-center gap-2 px-3 pt-1 text-[12px] text-muted" role="status" title={status === 'live' ? 'Engine connected. Everything runs on this computer.' : undefined}>
      <span className={cn('h-2 w-2 shrink-0 rounded-full', status === 'live' ? 'bg-brand' : status === 'connecting' ? 'animate-pulse2 bg-faint' : 'bg-warn')} />
      {label}
    </div>
  )
}
