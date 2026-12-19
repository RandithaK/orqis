import { create } from 'zustand'
import { connectEvents, type SystemInfo } from '@/api/client'
import { useApp } from './app'
import { useChat } from './chat'
import { refreshAgents } from './liveAgents'
import { onRunEvent, resetForLive } from './liveRuns'
import { useModels } from './models'
import { useProjects } from './projects'
import { useRun } from './run'
import { useResources } from './resources'
import { useEngineSettings, type EngineSettings } from './settings'
import { useImages } from './images'
import { useTools } from './tools'
import { useAssistant } from './assistant'

/**
 * - connecting: first attempt in progress
 * - live: engine connected; hardware data is real
 * - demo: engine unreachable; the UI runs on simulated data
 */
export type ConnectionStatus = 'connecting' | 'live' | 'demo'

interface ConnectionState {
  status: ConnectionStatus
  version: string | null
  system: SystemInfo | null
}

export const useConnection = create<ConnectionState>(() => ({ status: 'connecting', version: null, system: null }))

/** Open the engine event stream. Call once at startup; returns a disposer. */
let wasLive = false

export function startEngineConnection(): () => void {
  // Give the engine a moment to start (Electron launches it alongside the window).
  const demoTimer = setTimeout(() => {
    if (useConnection.getState().status === 'connecting') useConnection.setState({ status: 'demo' })
  }, 4000)

  const stop = connectEvents({
    onClose: () => {
      if (useConnection.getState().status === 'live') useConnection.setState({ status: 'demo' })
    },
    onEvent: (e) => {
      switch (e.type) {
        case 'hello': {
          const { system, history, version } = e.data
          useConnection.setState({ status: 'live', system, version })
          if (system.budgets) useApp.getState().updateSettings({ vramLimit: system.budgets.vram_gb, ramLimit: system.budgets.ram_gb })
          useResources.getState().ingestHistory(history)
          const models = useModels.getState()
          void models.refresh()
          void models.refreshCatalog()
          void models.refreshStorage()
          void useChat.getState().refreshList()
          void useTools.getState().refresh()
          void useTools.getState().refreshActivity()
          void refreshAgents()
          void useProjects.getState().refresh()
          void useImages.getState().refresh()
          void useAssistant.getState().refresh()
          void useEngineSettings.getState().refresh()
          if (!wasLive) {
            // Live engine: the Workspace starts on real chat, and the autonomous view starts empty (no demo run).
            resetForLive()
            useRun.getState().setMode('chat')
          }
          wasLive = true
          break
        }
        case 'resources.sample':
          useResources.getState().ingest(e.data)
          break
        default:
          if (e.type.startsWith('assistant.')) useAssistant.getState().onEvent(e.type, e.data)
          else if (e.type.startsWith('model')) useModels.getState().onEvent(e.type, e.data)
          else if (e.type.startsWith('chat.')) useChat.getState().onEvent(e.type, e.data)
          else if (/^(run|step)\./.test(e.type) || e.type === 'route.decided') onRunEvent(e.type, e.data)
          else if (e.type === 'agents.changed') void refreshAgents()
          else if (e.type === 'projects.changed') void useProjects.getState().refresh()
          else if (e.type === 'settings.changed') useEngineSettings.getState().ingest(e.data as EngineSettings)
          else if (/^(tools?|approval)\./.test(e.type)) useTools.getState().onEvent(e.type, e.data)
          else if (/^images?\./.test(e.type)) useImages.getState().onEvent(e.type, e.data)
      }
    }
  })

  return () => {
    clearTimeout(demoTimer)
    stop()
  }
}

export const isLive = (): boolean => useConnection.getState().status === 'live'
