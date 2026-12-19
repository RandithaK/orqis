/** Agents from the engine (configs/agents.yaml + your edits), mirrored into the app store. */
import { api } from '@/api/client'
import type { Agent } from '@/data/types'
import { useApp } from './app'

interface WireAgent {
  id: string
  name: string
  role: Agent['role']
  model: string
  tools: string[]
  description: string
  instructions: string
  active: boolean
  builtin: boolean
}

const toAgent = (a: WireAgent): Agent => ({
  id: a.id,
  name: a.name,
  role: a.role,
  description: a.description,
  instructions: a.instructions,
  modelId: a.model,
  tools: a.tools,
  active: a.active,
  builtin: a.builtin
})

const toWire = (a: Partial<Agent>): Partial<WireAgent> => ({
  name: a.name,
  role: a.role,
  description: a.description,
  instructions: a.instructions,
  model: a.modelId,
  tools: a.tools,
  active: a.active
})

const fail = (e: unknown): void => {
  const msg = e instanceof Error ? e.message : String(e)
  useApp.getState().toast(/\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg, 'error')
}

export async function refreshAgents(): Promise<void> {
  try {
    const { agents } = await api<{ agents: WireAgent[] }>('/api/agents')
    useApp.setState({ agents: agents.map(toAgent) })
  } catch (e) {
    console.warn('Could not load agents', e)
  }
}

export async function updateAgentLive(id: string, patch: Partial<Agent>): Promise<void> {
  useApp.getState().updateAgent(id, patch) // optimistic
  try {
    await api(`/api/agents/${id}`, { method: 'PUT', body: JSON.stringify(toWire(patch)) })
  } catch (e) {
    fail(e)
  }
  void refreshAgents()
}

export async function createAgentLive(agent: Omit<Agent, 'id' | 'builtin'>): Promise<void> {
  try {
    await api('/api/agents', { method: 'POST', body: JSON.stringify(toWire(agent)) })
  } catch (e) {
    fail(e)
  }
  void refreshAgents()
}

export async function deleteAgentLive(id: string): Promise<void> {
  try {
    await api(`/api/agents/${id}`, { method: 'DELETE' })
  } catch (e) {
    fail(e)
  }
  void refreshAgents()
}
