import { useState } from 'react'
import { Bot, Plus, Sparkles, Trash2, Wand2 } from 'lucide-react'
import { Badge, Button, Card, Field, FieldGroup, Modal, Page, PageHeader, Toggle, inputCls } from '@/components/ui'
import { MODELS } from '@/data/mock'
import { useModelLabel } from '@/lib/modelName'
import type { Agent } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { useModels } from '@/store/models'
import { createAgentLive, deleteAgentLive, updateAgentLive } from '@/store/liveAgents'
import { useActiveRun } from '@/store/run'
import { useTools } from '@/store/tools'

const ROLE_TONE: Record<Agent['role'], 'blue' | 'green' | 'amber' | 'gray'> = { Planner: 'blue', Executor: 'green', Reviewer: 'amber', Custom: 'gray' }

export function AgentsPage(): JSX.Element {
  const modelLabel = useModelLabel()
  const agents = useApp((s) => s.agents)
  const tools = useApp((s) => s.tools)
  const updateAgent = useApp((s) => s.updateAgent)
  const settings = useApp((s) => s.settings)
  const updateSettings = useApp((s) => s.updateSettings)
  const run = useActiveRun()
  const live = useConnection((s) => s.status === 'live')
  const [editing, setEditing] = useState<Agent | 'new' | null>(null)

  const statusOf = (a: Agent): { label: string; tone: 'green' | 'amber' | 'gray' | 'outline' } => {
    if (!a.active) return { label: 'Inactive', tone: 'outline' }
    const st = run?.steps.find((s) => s.agentId === a.id && ['running', 'loading', 'awaiting'].includes(s.status))
    if (st && run?.status !== 'stopped') return st.status === 'awaiting' ? { label: 'Waiting for approval', tone: 'amber' } : { label: `Working · ${st.short}`, tone: 'green' }
    return { label: 'Idle', tone: 'gray' }
  }

  return (
    <Page>
      <PageHeader
        title="Agents"
        subtitle="Planner, executor and reviewer agents. Each has a role, instructions, a model and a set of tools."
        actions={
          <Button variant="primary" icon={Plus} onClick={() => setEditing('new')}>
            Create agent
          </Button>
        }
      />
      {!live && (
      <Card className="mb-5 flex items-center gap-4 px-5 py-4">
        <span className="flex h-10 w-10 items-center justify-center rounded-xl bg-brand-soft text-brand-ink">
          <Wand2 className="h-5 w-5" />
        </span>
        <div className="flex-1">
          <div className="text-[14px] font-semibold">Automatic agent selection</div>
          <p className="text-[12.5px] text-muted">The Planner assigns the best active agent to each step. Turn off to pick agents yourself for every task.</p>
        </div>
        <Toggle checked={settings.autoRouting} onChange={(v) => updateSettings({ autoRouting: v })} label="Automatic agent selection" />
      </Card>
      )}
      <div className="grid grid-cols-2 gap-4 xl:grid-cols-3">
        {agents.map((a) => {
          const st = statusOf(a)
          return (
            <Card key={a.id} className={cn('flex flex-col p-5 transition-opacity', !a.active && 'opacity-60')}>
              <div className="flex items-start gap-3">
                <span className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-surface-2">
                  <Bot className="h-5 w-5 text-ink/80" strokeWidth={1.8} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[14.5px] font-semibold">{a.name}</div>
                  <div className="mt-1 flex gap-1.5">
                    <Badge tone={ROLE_TONE[a.role]}>{a.role}</Badge>
                    {!a.builtin && <Badge tone="outline">Custom</Badge>}
                  </div>
                </div>
                <Toggle checked={a.active} onChange={(v) => (live ? void updateAgentLive(a.id, { active: v }) : updateAgent(a.id, { active: v }))} label={`Activate ${a.name}`} />
              </div>
              <p className="mt-3 flex-1 text-[12.5px] text-muted">{a.description}</p>
              <dl className="mt-4 space-y-1.5 text-[12.5px]">
                <div className="flex justify-between gap-3">
                  <dt className="text-muted">Model</dt>
                  <dd className="font-medium">{modelLabel(a.modelId)}</dd>
                </div>
                <div className="flex justify-between gap-3">
                  <dt className="text-muted">Tools</dt>
                  <dd className="truncate text-right">{a.tools.length ? a.tools.map((t) => tools.find((x) => x.id === t)?.name ?? t).join(', ') : 'None'}</dd>
                </div>
              </dl>
              <div className="mt-4 flex items-center justify-between border-t border-line pt-3">
                <span className="inline-flex items-center gap-2 text-[12.5px]">
                  <span className={cn('h-2 w-2 rounded-full', st.tone === 'green' ? 'animate-pulse2 bg-brand' : st.tone === 'amber' ? 'bg-warn' : 'bg-line')} />
                  <span className="max-w-[170px] truncate">{st.label}</span>
                </span>
                <Button size="sm" variant="ghost" onClick={() => setEditing(a)}>
                  Configure
                </Button>
              </div>
            </Card>
          )
        })}
      </div>
      {editing && <AgentEditor agent={editing === 'new' ? null : editing} onClose={() => setEditing(null)} />}
    </Page>
  )
}

function AgentEditor({ agent, onClose }: { agent: Agent | null; onClose: () => void }): JSX.Element {
  const demoTools = useApp((s) => s.tools)
  const live = useConnection((s) => s.status === 'live')
  const groups = useTools((s) => s.info?.groups)
  // Live: the engine's real tool groups; demo: the sample list.
  const tools = live && groups ? groups.map((g) => ({ id: g.id, name: g.name })) : demoTools
  const liveModels = useModels((s) => s.models)
  // Live: the engine's downloaded models (plus the agent's current one, even if it was removed); demo: the samples.
  const models = live
    ? liveModels
        .filter((m) => m.installed || m.id === agent?.modelId)
        .map((m) => ({ id: m.id, name: m.name, detail: [m.params, ...m.caps.slice(0, 2)].filter(Boolean).join(' · ') + (m.installed ? '' : ' · not downloaded') }))
    : MODELS.map((m) => ({ id: m.id, name: m.name, detail: `${m.params} · ${m.caps.slice(0, 2).join(', ')}` }))
  const { updateAgent, addAgent, removeAgent, toast } = useApp.getState()
  const [draft, setDraft] = useState<Omit<Agent, 'id' | 'builtin'>>(
    agent ?? { name: '', role: 'Custom', description: '', instructions: '', modelId: 'small', tools: [], active: true }
  )
  const set = (patch: Partial<Agent>): void => setDraft({ ...draft, ...patch })

  return (
    <Modal open onClose={onClose} title={agent ? `Configure ${agent.name}` : 'Create agent'} width={640}>
      <form
        className="space-y-4 p-5"
        onSubmit={(e) => {
          e.preventDefault()
          if (live) void (agent ? updateAgentLive(agent.id, draft) : createAgentLive(draft))
          else if (agent) updateAgent(agent.id, draft)
          else addAgent(draft)
          toast(agent ? 'Agent updated' : `Agent “${draft.name}” created`)
          onClose()
        }}
      >
        <div className="grid grid-cols-2 gap-4">
          <Field label="Name">
            <input value={draft.name} onChange={(e) => set({ name: e.target.value })} placeholder="e.g. Citation Checker" className={inputCls} />
          </Field>
          <Field label="Role">
            <select value={draft.role} onChange={(e) => set({ role: e.target.value as Agent['role'] })} className={inputCls}>
              {(['Planner', 'Executor', 'Reviewer', 'Custom'] as const).map((r) => (
                <option key={r}>{r}</option>
              ))}
            </select>
          </Field>
        </div>
        <Field label="Description">
          <input value={draft.description} onChange={(e) => set({ description: e.target.value })} placeholder="What is this agent for?" className={inputCls} />
        </Field>
        <Field label="Role-specific instructions" hint="Prepended to this agent's system prompt.">
          <textarea value={draft.instructions} onChange={(e) => set({ instructions: e.target.value })} rows={4} className={cn(inputCls, 'resize-none')} />
        </Field>
        <FieldGroup label="Model">
          <div className="grid grid-cols-3 gap-2">
            {models.map((m) => (
              <button
                type="button"
                key={m.id}
                onClick={() => set({ modelId: m.id })}
                className={cn('rounded-xl border px-3 py-2.5 text-left', draft.modelId === m.id ? 'border-brand bg-brand-soft/60' : 'border-line hover:bg-surface-2')}
              >
                <div className="text-[13px] font-medium">{m.name}</div>
                <div className="truncate text-[11.5px] text-muted">{m.detail}</div>
              </button>
            ))}
          </div>
        </FieldGroup>
        <FieldGroup label="Tools">
          <div className="flex flex-wrap gap-2">
            {tools.map((t) => {
              const on = draft.tools.includes(t.id)
              return (
                <button
                  type="button"
                  key={t.id}
                  onClick={() => set({ tools: on ? draft.tools.filter((x) => x !== t.id) : [...draft.tools, t.id] })}
                  className={cn('rounded-full border px-3 py-1 text-[12.5px]', on ? 'border-brand bg-brand-soft text-brand-ink' : 'border-line text-muted hover:text-ink')}
                >
                  {t.name}
                </button>
              )
            })}
          </div>
        </FieldGroup>
        <div className="flex items-center gap-2 pt-2">
          {agent && !agent.builtin && (
            <Button
              type="button"
              variant="danger"
              icon={Trash2}
              onClick={() => {
                if (live) void deleteAgentLive(agent.id)
                else removeAgent(agent.id)
                toast('Agent deleted')
                onClose()
              }}
            >
              Delete
            </Button>
          )}
          <div className="flex-1" />
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" icon={agent ? undefined : Sparkles} disabled={!draft.name.trim()}>
            {agent ? 'Save changes' : 'Create agent'}
          </Button>
        </div>
      </form>
    </Modal>
  )
}
