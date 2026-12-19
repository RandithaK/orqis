import {
  Bot,
  Box,
  CalendarClock,
  ChartColumn,
  FolderClosed,
  History,
  House,
  ImageIcon,
  MessageSquareText,
  Mic,
  Network,
  Plug,
  Settings,
  Wrench,
  type LucideIcon
} from 'lucide-react'
import type { PageId } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { useRun } from '@/store/run'
import { Logo } from '@/components/Logo'

interface NavItem {
  id: PageId
  label: string
  icon: LucideIcon
}

const MAIN: NavItem[] = [
  { id: 'home', label: 'Home', icon: House },
  { id: 'workspace', label: 'Workspace', icon: MessageSquareText },
  { id: 'assistant', label: 'Assistant', icon: Mic },
  { id: 'images', label: 'Images', icon: ImageIcon },
  { id: 'projects', label: 'Projects', icon: FolderClosed },
  { id: 'agents', label: 'Agents', icon: Bot },
  { id: 'models', label: 'Models', icon: Box },
  { id: 'orchestration', label: 'Orchestration', icon: Network },
  { id: 'resources', label: 'Resources', icon: ChartColumn },
  { id: 'tools', label: 'Tools', icon: Wrench },
  { id: 'history', label: 'History', icon: History },
  { id: 'settings', label: 'Settings', icon: Settings }
]

const SOON: NavItem[] = [
  { id: 'automations', label: 'Automations', icon: CalendarClock },
  { id: 'integrations', label: 'Integrations', icon: Plug }
]

export function Sidebar(): JSX.Element {
  const page = useApp((s) => s.page)
  const setPage = useApp((s) => s.setPage)
  const status = useRun((s) => s.runs[s.activeRunId]?.status)

  const item = (n: NavItem, soon = false): JSX.Element => {
    const active = page === n.id
    return (
      <button
        key={n.id}
        onClick={() => setPage(n.id)}
        aria-current={active ? 'page' : undefined}
        className={cn(
          'group flex h-9 w-full items-center gap-3 rounded-xl px-3 text-[13.5px] transition-colors',
          active ? 'bg-brand-soft font-medium text-ink' : 'text-ink/85 hover:bg-surface-2',
          soon && !active && 'text-muted'
        )}
      >
        <n.icon className={cn('h-[19px] w-[19px] shrink-0', active ? 'text-brand-ink' : 'text-muted group-hover:text-ink')} strokeWidth={1.8} />
        <span className="flex-1 text-left">{n.label}</span>
        {n.id === 'workspace' && (status === 'running' || status === 'awaiting') && (
          <span className={cn('h-2 w-2 rounded-full', status === 'awaiting' ? 'bg-warn' : 'animate-pulse2 bg-brand')} aria-label={status === 'awaiting' ? 'Waiting for approval' : 'Task running'} />
        )}
        {soon && <span className="rounded-md bg-surface-2 px-1.5 py-0.5 text-[10.5px] font-medium text-faint">Soon</span>}
      </button>
    )
  }

  return (
    <aside className="flex w-[224px] shrink-0 xl:w-[248px] flex-col border-r border-line bg-surface/60">
      <div className="drag flex items-center gap-2.5 px-5 pb-4 pt-4">
        <Logo className="h-9 w-9 shrink-0" />
        <div className="leading-tight">
          <div className="text-[17px] font-semibold tracking-[-0.02em]">Orqis Studio</div>
          <div className="text-[12px] text-muted">Local Multi-Agent AI</div>
        </div>
      </div>
      <div className="mx-4 border-t border-line" />
      <nav className="flex-1 space-y-px overflow-y-auto px-3 py-2">
        {MAIN.map((n) => item(n))}
        <div className="px-3 pb-1 pt-3 text-[11px] font-medium uppercase tracking-wider text-faint">Coming soon</div>
        {SOON.map((n) => item(n, true))}
      </nav>
      <div className="p-3">
        <EngineStatus />
      </div>
    </aside>
  )
}

function EngineStatus(): JSX.Element {
  const status = useConnection((s) => s.status)
  const label = { live: 'Engine connected', connecting: 'Connecting…', demo: 'Demo data' }[status]
  const hint = {
    live: 'Everything runs on this computer',
    connecting: 'Starting the local engine',
    demo: 'Engine offline — showing sample data'
  }[status]
  return (
    <div className="rounded-2xl border border-line bg-surface px-3.5 py-2.5 shadow-card" role="status">
      <div className="flex items-center gap-2 text-[13.5px] font-semibold">
        <span className={cn('h-2.5 w-2.5 shrink-0 rounded-full', status === 'live' ? 'bg-brand' : status === 'connecting' ? 'animate-pulse2 bg-faint' : 'bg-warn')} />
        {label}
      </div>
      <p className="mt-0.5 pl-[18px] text-[12px] text-muted">{hint}</p>
    </div>
  )
}
