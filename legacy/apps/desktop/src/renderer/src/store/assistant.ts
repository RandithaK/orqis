import { create } from 'zustand'
import { api } from '@/api/client'
import { assistantAudio, assistantOverlay } from '@/lib/assistantAudio'
import { useApp } from './app'
import type { LiveMessage, ToolCallInfo } from './chat'

export interface AssistantSettings {
  wake_phrase: string
  voice: number
  speed: number
  auto_memory: boolean
  followup_seconds: number
  wake_threshold: number
}
export interface Memory { key: string; text: string; source_message: string; updated_at: number }
export interface MicrophoneStatus { connected: boolean; level: number; last_frame_at: number; last_sound_at: number; label: string }
export interface AssistantStatus {
  state: string
  error: string | null
  session_id: string | null
  turn_id: string
  conversation_id: string | null
  voice: boolean
  testing: boolean
  muted: boolean
  microphone: MicrophoneStatus
  runtime_ready: boolean
  model_ready: boolean
  visual_ready: boolean
  settings: AssistantSettings
  setup: { state: string; stage: string; received?: number; total?: number }
  browser: { connected: boolean; paired: boolean; name: string }
  memories: Memory[]
  messages: LiveMessage[]
}
interface AssistantStore {
  status: AssistantStatus | null
  starting: boolean
  transcript: string
  microphone: MicrophoneStatus | null
  refresh: () => Promise<void>
  startVoice: (testOnly?: boolean) => Promise<void>
  stop: () => Promise<void>
  interrupt: () => Promise<void>
  listenNow: () => Promise<void>
  mute: () => void
  send: (text: string) => Promise<boolean>
  open: (id: string) => Promise<void>
  newConversation: () => Promise<void>
  update: (patch: Partial<AssistantSettings>) => Promise<void>
  onEvent: (type: string, data: unknown) => void
}
const fail = (e: unknown): void => {
  const raw = e instanceof Error ? e.message : String(e)
  useApp.getState().toast(/\{"detail":"(.*)"\}$/s.exec(raw)?.[1] ?? raw, 'error')
}

export const useAssistant = create<AssistantStore>((set, get) => ({
  status: null, starting: false, transcript: '', microphone: null,
  refresh: async () => {
    try { const status = await api<AssistantStatus>('/api/assistant/status'); set({ status, microphone: status.microphone }) }
    catch (e) { console.warn('Assistant unavailable', e) }
  },
  startVoice: async (testOnly = false) => {
    if (get().starting) return
    set({ starting: true })
    const conversation = get().status?.conversation_id
    try {
      if (get().status?.session_id) await get().stop()
      await assistantAudio.prepare()
      const result = await api<{ audio_token: string }>('/api/assistant/start', { method: 'POST', body: JSON.stringify({
        voice: true, test_only: testOnly, conversation_id: testOnly ? null : conversation }) })
      await assistantAudio.connect(result.audio_token)
      await get().refresh()
      if (!testOnly) window.orqis?.assistant.showOverlay(true)
    } catch (e) {
      assistantAudio.close()
      await api('/api/assistant/stop', { method: 'POST' }).catch(() => {})
      fail(e)
    } finally { set({ starting: false }) }
  },
  stop: async () => {
    if (assistantOverlay) { window.orqis?.assistant.command('stop'); return }
    assistantAudio.close()
    window.orqis?.assistant.showOverlay(false)
    try { await api('/api/assistant/stop', { method: 'POST' }); await get().refresh() } catch (e) { fail(e) }
  },
  interrupt: async () => {
    if (assistantOverlay) { window.orqis?.assistant.command('interrupt'); return }
    assistantAudio.stopPlayback()
    try { await api('/api/assistant/interrupt', { method: 'POST' }) } catch (e) { fail(e) }
  },
  listenNow: async () => {
    try { await api('/api/assistant/listen', { method: 'POST' }) } catch (e) { fail(e) }
  },
  mute: () => {
    if (assistantOverlay) { window.orqis?.assistant.command('mute'); return }
    const status = get().status
    if (!status) return
    assistantAudio.mute(!status.muted)
    set({ status: { ...status, muted: !status.muted } })
  },
  send: async (text) => {
    try {
      const status = get().status
      if (!status?.session_id) {
        await api('/api/assistant/start', { method: 'POST', body: JSON.stringify({ conversation_id: status?.conversation_id }) })
        await get().refresh()
      }
      await api('/api/assistant/turn', { method: 'POST', body: JSON.stringify({ text }) })
      return true
    } catch (e) { fail(e); return false }
  },
  open: async (id) => {
    await get().stop()
    try { await api('/api/assistant/start', { method: 'POST', body: JSON.stringify({ conversation_id: id }) }); await get().refresh() }
    catch (e) { fail(e) }
  },
  newConversation: async () => {
    await get().stop()
    try { await api('/api/assistant/start', { method: 'POST', body: '{}' }); await get().refresh() }
    catch (e) { fail(e) }
    set({ transcript: '' })
  },
  update: async (patch) => {
    try {
      const settings = await api<AssistantSettings>('/api/assistant/settings', { method: 'PUT', body: JSON.stringify(patch) })
      set(s => ({ status: s.status ? { ...s.status, settings } : null }))
    } catch (e) { fail(e) }
  },
  onEvent: (type, data) => {
    const d = data as Record<string, unknown>
    const status = get().status
    if (!status) { void get().refresh(); return }
    const patch = (values: Partial<AssistantStatus>): void => set(s => ({ status: s.status ? { ...s.status, ...values } : null }))
    if (type === 'assistant.state') {
      patch({ state: d.state as string, error: d.error as string | null, session_id: d.session_id as string | null,
        turn_id: d.turn_id as string, voice: d.voice as boolean, muted: d.muted as boolean })
      if (d.state === 'off' && !assistantOverlay) {
        assistantAudio.close(); window.orqis?.assistant.showOverlay(false)
      }
    } else if (type === 'assistant.microphone') set({ microphone: d as unknown as MicrophoneStatus })
    else if (type === 'assistant.setup') {
      patch({ setup: d as unknown as AssistantStatus['setup'] })
      if (d.state === 'done' || d.state === 'error') void get().refresh()
    } else if (type === 'assistant.browser') patch({ browser: d as unknown as AssistantStatus['browser'] })
    else if (type === 'assistant.memories') patch({ memories: d.memories as Memory[] })
    else if (type === 'assistant.transcript') set({ transcript: d.text as string })
    else if (type === 'assistant.error') fail(d.error)
    else if (type === 'assistant.started') patch({ conversation_id: d.conversation_id as string, turn_id: d.turn_id as string,
      messages: [...status.messages, d.user as LiveMessage, d.reply as LiveMessage] })
    else if (['assistant.delta', 'assistant.tool', 'assistant.done'].includes(type)) {
      const messages = status.messages.map(m => {
        if (m.id !== d.message_id) return m
        if (type === 'assistant.delta') return { ...m, content: m.content + String(d.content || '') }
        if (type === 'assistant.done') return { ...m, content: d.content as string, status: d.status as LiveMessage['status'],
          error: d.error as string | null, stats: d.stats as LiveMessage['stats'] }
        const call = d.call as ToolCallInfo
        const calls = [...(m.tool_calls || [])]
        const index = calls.findIndex(c => c.id === call.id)
        if (index === -1) calls.push(call); else calls[index] = call
        return { ...m, tool_calls: calls }
      })
      patch({ messages })
    }
  }
}))

assistantAudio.onDisconnect = reason => {
  void useAssistant.getState().stop()
  useApp.getState().toast(reason || 'Microphone connection ended. Start listening to reconnect.', 'error')
}
