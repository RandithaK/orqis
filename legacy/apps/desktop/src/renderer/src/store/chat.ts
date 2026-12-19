import { create } from 'zustand'
import { api } from '@/api/client'
import { useApp } from './app'
import { useProjects } from './projects'

export type MessageStatus = 'streaming' | 'complete' | 'cancelled' | 'error'

export interface ChatStats {
  ttft_ms?: number | null
  tok_s?: number | null
  prompt_tok_s?: number | null
  completion_tokens?: number | null
  prompt_tokens?: number | null
  switch_s?: number
  total_s?: number
  finish_reason?: string | null
  thinking?: boolean
}

export interface ToolCallInfo {
  id: string
  name: string
  title: string
  args: Record<string, unknown>
  status: 'running' | 'ok' | 'error' | 'denied'
  error?: string | null
  preview?: string
  duration_ms?: number
  files?: string[]
  files_abs?: string[]
  snapshot?: string | null
  approval?: string | null
}

export interface LiveMessage {
  id: string
  conversation_id: string
  role: 'user' | 'assistant'
  content: string
  reasoning: string
  model_id: string | null
  route_reason: string | null
  status: MessageStatus
  error: string | null
  stats: ChatStats | null
  attachments: { name: string; content?: string }[] | null
  tool_calls?: ToolCallInfo[] | null
  created_at: number
}

export interface ConversationSummary {
  id: string
  title: string
  kind: 'chat' | 'task' | 'assistant'
  project: string | null
  created_at: number
  updated_at: number
  message_count: number
  last_model: string | null
  preview: string
}

export interface PendingAttachment {
  name: string
  content: string
}

interface Switching {
  messageId: string
  modelId: string
  evicted: string[]
}

interface ChatState {
  conversationId: string | null
  title: string
  messages: LiveMessage[]
  activeMessageId: string | null
  switching: Switching | null
  conversations: ConversationSummary[]
  thinking: boolean
  tools: boolean
  model: string
  /** (timestamp, characters) of recent deltas, for a live tokens/s estimate. */
  recent: { t: number; n: number }[]
  lastStats: ChatStats | null
  setThinking: (v: boolean) => void
  setTools: (v: boolean) => void
  setModel: (id: string) => void
  send: (text: string, attachments: PendingAttachment[]) => Promise<boolean>
  /** Image mode: the prompt goes straight to the image model; the picture is saved in this conversation. */
  sendImage: (text: string, opts: { model: string | null; width: number; height: number }) => Promise<boolean>
  cancel: () => Promise<void>
  newChat: () => void
  open: (id: string) => Promise<void>
  refreshList: (q?: string) => Promise<void>
  rename: (title: string) => Promise<void>
  remove: (id: string) => Promise<void>
  onEvent: (type: string, data: unknown) => void
}

const errorText = (e: unknown): string => {
  const msg = e instanceof Error ? e.message : String(e)
  return /\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg
}

export const useChat = create<ChatState>((set, get) => {
  const patch = (id: string, fn: (m: LiveMessage) => Partial<LiveMessage>): void =>
    set({ messages: get().messages.map((m) => (m.id === id ? { ...m, ...fn(m) } : m)) })

  const ensureMessages = (info: Record<string, unknown>, text?: string, attachments?: PendingAttachment[]): void => {
    const s = get()
    if (s.conversationId && s.conversationId !== info.conversation_id) return // another conversation (e.g. another window)
    const now = Date.now() / 1000
    const add: LiveMessage[] = []
    const ids = new Set(s.messages.map((m) => m.id))
    // The chat.started event may arrive before the HTTP response; it carries the user's text, so the
    // user message is always added before the reply placeholder whichever comes first.
    const userText = text ?? (info.user_text as string | undefined)
    const names = attachments?.map((a) => a.name) ?? (info.attachments as string[] | undefined) ?? []
    if (!ids.has(info.user_message_id as string) && userText !== undefined)
      add.push({
        id: info.user_message_id as string, conversation_id: info.conversation_id as string, role: 'user', content: userText, reasoning: '', model_id: null,
        route_reason: null, status: 'complete', error: null, stats: null, attachments: names.length ? names.map((name) => ({ name })) : null, created_at: now
      })
    if (!ids.has(info.message_id as string))
      add.push({
        id: info.message_id as string, conversation_id: info.conversation_id as string, role: 'assistant', content: '', reasoning: '',
        model_id: info.model_id as string, route_reason: info.reason as string, status: 'streaming', error: null, stats: null, attachments: null, created_at: now
      })
    set({
      conversationId: info.conversation_id as string,
      title: s.conversationId ? s.title : (info.conversation_title as string) ?? s.title,
      messages: [...s.messages, ...add],
      activeMessageId: info.message_id as string
    })
  }

  return {
    conversationId: null,
    title: 'New chat',
    messages: [],
    activeMessageId: null,
    switching: null,
    conversations: [],
    thinking: false,
    tools: true,
    model: 'auto',
    recent: [],
    lastStats: null,
    setThinking: (thinking) => set({ thinking }),
    setTools: (tools) => set({ tools }),
    setModel: (model) => set({ model }),

    send: async (text, attachments) => {
      const s = get()
      if (s.activeMessageId) return false
      try {
        const info = await api<Record<string, unknown>>('/api/chat', {
          method: 'POST',
          body: JSON.stringify({
            text, conversation_id: s.conversationId, model: s.model, thinking: s.thinking, tools: s.tools, attachments,
            // Only used when this starts a new conversation; an existing one keeps its project.
            project_id: s.conversationId ? null : useProjects.getState().activeId
          })
        })
        ensureMessages(info, text, attachments)
        return true
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
        return false
      }
    },

    sendImage: async (text, opts) => {
      const s = get()
      if (s.activeMessageId) return false
      try {
        const info = await api<Record<string, unknown>>('/api/images/chat', {
          method: 'POST',
          body: JSON.stringify({
            text, conversation_id: s.conversationId, model: opts.model, width: opts.width, height: opts.height,
            project_id: s.conversationId ? null : useProjects.getState().activeId
          })
        })
        ensureMessages(info, text, [])
        return true
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
        return false
      }
    },

    cancel: async () => {
      const id = get().activeMessageId
      if (!id) return
      try {
        await api(`/api/chat/cancel?message_id=${encodeURIComponent(id)}`, { method: 'POST' })
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
      }
    },

    newChat: () => {
      if (get().activeMessageId) return useApp.getState().toast('Wait for the current reply to finish, or stop it first.', 'error')
      set({ conversationId: null, title: 'New chat', messages: [], switching: null })
    },

    open: async (id) => {
      try {
        const conv = await api<{ id: string; title: string; project: string | null; messages: LiveMessage[] }>(`/api/conversations/${id}`)
        const streaming = conv.messages.find((m) => m.status === 'streaming')
        useProjects.getState().setActive(conv.project)
        set({ conversationId: conv.id, title: conv.title, messages: conv.messages, activeMessageId: streaming?.id ?? null, switching: null })
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
      }
    },

    refreshList: async (q) => {
      try {
        const qs = q ? `?q=${encodeURIComponent(q)}` : ''
        set({ conversations: (await api<{ conversations: ConversationSummary[] }>(`/api/conversations${qs}`)).conversations })
      } catch (e) {
        console.warn('Could not load conversations', e)
      }
    },

    rename: async (title) => {
      const id = get().conversationId
      set({ title })
      if (!id) return
      try {
        await api(`/api/conversations/${id}`, { method: 'PATCH', body: JSON.stringify({ title }) })
        void get().refreshList()
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
      }
    },

    remove: async (id) => {
      try {
        await api(`/api/conversations/${id}`, { method: 'DELETE' })
        if (get().conversationId === id) set({ conversationId: null, title: 'New chat', messages: [], activeMessageId: null })
        set({ conversations: get().conversations.filter((c) => c.id !== id) })
      } catch (e) {
        useApp.getState().toast(errorText(e), 'error')
      }
    },

    onEvent: (type, data) => {
      const d = data as Record<string, unknown>
      const id = d.message_id as string
      switch (type) {
        case 'chat.started':
          ensureMessages(d)
          break
        case 'chat.tool': {
          const call = d.call as ToolCallInfo
          patch(id, (m) => {
            const calls = m.tool_calls ?? []
            const i = calls.findIndex((c) => c.id === call.id)
            return { tool_calls: i < 0 ? [...calls, call] : calls.map((c, j) => (j === i ? { ...c, ...call } : c)) }
          })
          break
        }
        case 'chat.status':
          set({ switching: { messageId: id, modelId: d.model_id as string, evicted: (d.evicted as string[]) ?? [] } })
          break
        case 'chat.delta': {
          const c = (d.content as string) ?? ''
          const r = (d.reasoning as string) ?? ''
          patch(id, (m) => ({ content: m.content + c, reasoning: m.reasoning + r }))
          const now = performance.now()
          set({ recent: [...get().recent.filter((x) => now - x.t < 3000), { t: now, n: c.length + r.length }] })
          break
        }
        case 'chat.done': {
          const stats = (d.stats as ChatStats) ?? null
          patch(id, () => ({ status: d.status as MessageStatus, error: (d.error as string) ?? null, stats }))
          set({ activeMessageId: get().activeMessageId === id ? null : get().activeMessageId, switching: null, recent: [], lastStats: stats ?? get().lastStats })
          if (d.status === 'error') useApp.getState().toast(`Reply failed: ${d.error as string}`, 'error')
          void get().refreshList()
          break
        }
      }
    }
  }
})

/** Rough live generation speed from recent deltas (≈3.5 characters per token). */
export function liveTokensPerSecond(): number {
  const { recent, activeMessageId } = useChat.getState()
  if (!activeMessageId) return 0
  const now = performance.now()
  const window = recent.filter((x) => now - x.t < 1500)
  return window.reduce((s, x) => s + x.n, 0) / 3.5 / 1.5
}
