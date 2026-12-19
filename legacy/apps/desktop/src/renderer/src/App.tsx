import { useEffect, type ComponentType } from 'react'
import { AlertCircle, CheckCircle2 } from 'lucide-react'
import { ApprovalDialog } from '@/components/ApprovalDialog'
import { Sidebar } from '@/components/Sidebar'
import { TitleBar } from '@/components/TitleBar'
import { AssistantOverlay } from '@/components/AssistantOverlay'
import { AssistantPage } from '@/pages/Assistant'
import { assistantAudio, assistantOverlay } from '@/lib/assistantAudio'
import { useAssistant } from '@/store/assistant'
import type { PageId } from '@/data/types'
import { AgentsPage } from '@/pages/Agents'
import { ComingSoonPage } from '@/pages/ComingSoon'
import { HistoryPage } from '@/pages/History'
import { HomePage } from '@/pages/Home'
import { ImagesPage } from '@/pages/Images'
import { ModelsPage } from '@/pages/Models'
import { OrchestrationPage } from '@/pages/Orchestration'
import { ProjectsPage } from '@/pages/Projects'
import { ResourcesPage } from '@/pages/Resources'
import { SettingsPage } from '@/pages/Settings'
import { ToolsPage } from '@/pages/Tools'
import { WorkspacePage } from '@/pages/Workspace'
import { useApp } from '@/store/app'
import { startEngineConnection, isLive } from '@/store/connection'
import { useResources } from '@/store/resources'
import { useRun } from '@/store/run'

const PAGES: Record<PageId, ComponentType> = {
  assistant: AssistantPage,
  home: HomePage,
  workspace: WorkspacePage,
  projects: ProjectsPage,
  agents: AgentsPage,
  models: ModelsPage,
  orchestration: OrchestrationPage,
  resources: ResourcesPage,
  tools: ToolsPage,
  history: HistoryPage,
  settings: SettingsPage,
  images: ImagesPage,
  automations: ComingSoonPage,
  integrations: ComingSoonPage
}

/** Drives the simulated orchestration engine and resource monitor. */
function useSimulation(): void {
  useEffect(() => {
    const STEP = 250
    let n = 0
    const id = setInterval(() => {
      useRun.getState().tick((STEP / 1000) * useApp.getState().settings.simSpeed)
      // Hardware metrics are real when the engine is connected; simulate only in demo mode.
      if (++n % 4 === 0 && !isLive()) useResources.getState().tick()
    }, STEP)
    return () => clearInterval(id)
  }, [])
}

function useThemeAttribute(): void {
  const theme = useApp((s) => s.theme)
  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)')
    const apply = (): void => {
      const resolved = theme === 'system' ? (mq.matches ? 'dark' : 'light') : theme
      document.documentElement.dataset.theme = resolved
    }
    apply()
    mq.addEventListener('change', apply)
    return () => mq.removeEventListener('change', apply)
  }, [theme])
}

export function App(): JSX.Element {
  return assistantOverlay ? <AssistantOverlay /> : <StudioApp />
}

function StudioApp(): JSX.Element {
  useEffect(() => startEngineConnection(), [])
  useEffect(() => {
    const dispose = window.orqis?.assistant.onCommand(command => {
      const assistant = useAssistant.getState()
      if (command === 'stop') void assistant.stop()
      else if (command === 'interrupt') void assistant.interrupt()
      else if (command === 'mute') assistant.mute()
      else if (command === 'toggle') {
        if (assistant.status?.voice) void assistant.stop()
        else { useApp.getState().setPage('assistant'); void assistant.startVoice() }
      }
    })
    return () => { dispose?.(); assistantAudio.close() }
  }, [])
  useSimulation()
  useThemeAttribute()
  const page = useApp((s) => s.page)
  const toasts = useApp((s) => s.toasts)
  const Page = PAGES[page]

  return (
    <div className="flex h-full">
      <Sidebar />
      <main className="flex min-w-0 flex-1 flex-col">
        <TitleBar />
        <div className="min-h-0 flex-1">
          <Page />
        </div>
      </main>
      <ApprovalDialog />
      <div className="pointer-events-none fixed bottom-5 right-5 z-50 flex flex-col items-end gap-2" aria-live="polite">
        {toasts.map((t) => (
          <div
            key={t.id}
            role={t.tone === 'error' ? 'alert' : undefined}
            className="pointer-events-auto flex max-w-[460px] animate-fade-in items-start gap-2 rounded-xl border border-line bg-surface px-3.5 py-2.5 text-[13px] shadow-pop"
          >
            {t.tone === 'error' ? <AlertCircle className="mt-px h-4 w-4 shrink-0 text-danger" /> : <CheckCircle2 className="mt-px h-4 w-4 shrink-0 text-brand" />}
            <span>{t.msg}</span>
          </div>
        ))}
      </div>
    </div>
  )
}
