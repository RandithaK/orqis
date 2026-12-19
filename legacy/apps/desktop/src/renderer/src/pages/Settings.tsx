import { useEffect, useState } from 'react'
import { AlertTriangle, CheckCircle2, Cpu, Info, Laptop, Moon, Paintbrush, PlugZap, Route, Server, Shield, Sun, XCircle } from 'lucide-react'
import { Badge, Button, Card, Field, Modal, Page, PageHeader, Segmented, Toggle, inputCls } from '@/components/ui'
import { Logo } from '@/components/Logo'
import { cn } from '@/lib/util'
import { api, BACKEND_URL } from '@/api/client'
import { useApp, type ThemePref } from '@/store/app'
import { useChat } from '@/store/chat'
import { useConnection } from '@/store/connection'
import { useProjects } from '@/store/projects'
import { useEngineSettings } from '@/store/settings'

const SECTIONS = [
  { id: 'hardware', label: 'Hardware budgets', icon: Cpu },
  { id: 'engine', label: 'Inference engine', icon: Server },
  { id: 'appearance', label: 'Appearance', icon: Paintbrush },
  { id: 'privacy', label: 'Privacy & data', icon: Shield },
  { id: 'about', label: 'About', icon: Info }
] as const

type SectionId = (typeof SECTIONS)[number]['id']

export function SettingsPage(): JSX.Element {
  const [section, setSection] = useState<SectionId>('hardware')
  return (
    <Page className="max-w-[1080px]">
      <PageHeader title="Settings" />
      <div className="grid grid-cols-[220px_1fr] gap-6">
        <nav className="space-y-0.5">
          {SECTIONS.map((s) => (
            <button
              key={s.id}
              onClick={() => setSection(s.id)}
              className={cn('flex h-9 w-full items-center gap-2.5 rounded-xl px-3 text-[13.5px]', section === s.id ? 'bg-surface font-medium shadow-card' : 'text-muted hover:text-ink')}
            >
              <s.icon className="h-4 w-4" /> {s.label}
            </button>
          ))}
        </nav>
        <Card className="p-6">
          {section === 'hardware' && <Hardware />}
          {section === 'engine' && <Engine />}
          {section === 'appearance' && <Appearance />}
          {section === 'privacy' && <Privacy />}
          {section === 'about' && <About />}
        </Card>
      </div>
    </Page>
  )
}

function Section({ title, desc, children }: { title: string; desc?: string; children: React.ReactNode }): JSX.Element {
  return (
    <div>
      <h2 className="text-[16px] font-semibold">{title}</h2>
      {desc && <p className="mt-0.5 text-[12.5px] text-muted">{desc}</p>}
      <div className="mt-5 space-y-5">{children}</div>
    </div>
  )
}

function ToggleRow({ title, hint, checked, onChange }: { title: string; hint: string; checked: boolean; onChange: (v: boolean) => void }): JSX.Element {
  return (
    <div className="flex items-center gap-4">
      <div className="flex-1">
        <div className="text-[13.5px] font-medium">{title}</div>
        <div className="text-[12.5px] text-muted">{hint}</div>
      </div>
      <Toggle checked={checked} onChange={onChange} label={title} />
    </div>
  )
}

function EngineOffline(): JSX.Element {
  return (
    <div className="flex items-start gap-3 rounded-xl border border-line bg-surface-2 px-4 py-3 text-[13px]">
      <PlugZap className="mt-0.5 h-4 w-4 shrink-0 text-muted" />
      <span className="text-muted">
        These settings belong to the Orqis engine, which isn't running. Start it (Orqis Studio does this for you when the Python environment is set up) to change them.
      </span>
    </div>
  )
}

function Hardware(): JSX.Element {
  const live = useConnection((x) => x.status === 'live')
  const sys = useConnection((x) => x.system)
  const s = useEngineSettings((x) => x.settings)
  const update = useEngineSettings((x) => x.update)
  if (!live || !s) {
    return (
      <Section title="Hardware budgets" desc="Orqis never loads models beyond these limits.">
        <EngineOffline />
      </Section>
    )
  }
  const vramMax = s.vram_ceiling_gb ?? (sys?.gpu ? sys.gpu.vram_total_gb : 24)
  const ramMax = Math.max(4, Math.floor(sys?.ram_total_gb ?? 64))
  const threadMax = Math.max(1, sys?.cpu_threads ?? 16)
  return (
    <Section title="Hardware budgets" desc="Orqis never loads models beyond these limits. Changes apply to the next model load.">
      <div className="grid grid-cols-2 gap-6">
        <Field
          label={`VRAM budget — ${s.vram_budget_gb.toFixed(1)} GB`}
          hint={
            sys?.gpu
              ? `${sys.gpu.name}: ${sys.gpu.vram_total_gb.toFixed(1)} GB, of which up to ${vramMax.toFixed(1)} GB is usable for models (the display driver and runtime keep the rest).`
              : 'No NVIDIA GPU detected'
          }
        >
          <input type="range" min={1} max={vramMax} step={0.1} value={s.vram_budget_gb} onChange={(e) => void update({ vram_budget_gb: +e.target.value })} className="w-full" />
        </Field>
        <Field label={`RAM budget — ${s.ram_budget_gb.toFixed(0)} GB`} hint={sys ? `${sys.ram_total_gb.toFixed(1)} GB installed` : undefined}>
          <input type="range" min={2} max={ramMax} step={1} value={Math.min(s.ram_budget_gb, ramMax)} onChange={(e) => void update({ ram_budget_gb: +e.target.value })} className="w-full" />
        </Field>
        <Field label={`CPU threads — ${s.threads}`} hint={sys ? `${sys.cpu_cores} cores / ${sys.cpu_threads} threads available. Used for layers that run on the CPU.` : undefined}>
          <input type="range" min={1} max={threadMax} value={Math.min(s.threads, threadMax)} onChange={(e) => void update({ threads: +e.target.value })} className="w-full" />
        </Field>
      </div>
      <p className="text-[12px] text-muted">Each model's context window is set per model on the Models page.</p>
    </Section>
  )
}

function Engine(): JSX.Element {
  const live = useConnection((x) => x.status === 'live')
  const s = useEngineSettings((x) => x.settings)
  const runtime = useEngineSettings((x) => x.runtime)
  const { update, refreshRuntime } = useEngineSettings.getState()
  const toast = useApp((x) => x.toast)
  const setPage = useApp((x) => x.setPage)
  const [testing, setTesting] = useState(false)
  useEffect(() => {
    if (live) void refreshRuntime()
  }, [live, refreshRuntime])

  if (!live || !s) {
    return (
      <Section title="Inference engine">
        <EngineOffline />
      </Section>
    )
  }
  const test = async (): Promise<void> => {
    setTesting(true)
    const r = await refreshRuntime()
    setTesting(false)
    if (!r) return toast('The engine did not answer.', 'error')
    toast(r.available ? `${r.provider} ${r.version ?? ''} is ready` : `${r.provider}: ${r.detail}`, r.available ? 'ok' : 'error')
  }
  const providerName = runtime?.provider ?? s.provider
  return (
    <Section title="Inference engine" desc="How models are run. Set in configs/models.yaml; the options below override it and apply to the next model load.">
      <div className="flex items-center gap-4 rounded-xl border border-line px-4 py-3">
        {runtime?.available ? <CheckCircle2 className="h-5 w-5 shrink-0 text-brand" /> : <XCircle className="h-5 w-5 shrink-0 text-danger" />}
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2 text-[13.5px] font-medium">
            {providerName}
            {runtime?.version && <Badge tone="gray">{runtime.version}</Badge>}
            {runtime?.build && <span className="font-mono text-[11.5px] text-faint">{runtime.build}</span>}
          </div>
          <div className="truncate text-[12.5px] text-muted" title={runtime?.detail}>
            {runtime ? runtime.detail : 'Checking…'}
          </div>
        </div>
        <Button size="sm" onClick={() => void test()} disabled={testing}>
          {testing ? 'Testing…' : 'Test'}
        </Button>
      </div>
      <div className="grid grid-cols-2 gap-6">
        <Field label={`Default GPU layers — ${s.gpu_layers >= 99 ? 'all' : s.gpu_layers}`} hint="Layers kept on the GPU. Fewer saves VRAM but runs much slower. Models can override this on the Models page.">
          <input type="range" min={0} max={99} value={s.gpu_layers} onChange={(e) => void update({ gpu_layers: +e.target.value })} className="w-full" />
        </Field>
        <Field label="Batch size" hint="Tokens processed per step while reading the prompt.">
          <select value={s.batch_size} onChange={(e) => void update({ batch_size: +e.target.value })} className={inputCls}>
            {[128, 256, 512, 1024, 2048].map((b) => (
              <option key={b}>{b}</option>
            ))}
          </select>
        </Field>
      </div>
      <ToggleRow
        title="Flash attention"
        hint={
          s.provider === 'ollama'
            ? 'Faster and lets the KV cache be quantised (less VRAM). Ollama reads this when it starts, so it applies after restarting Orqis.'
            : 'Faster and lets the KV cache be quantised (less VRAM).'
        }
        checked={s.flash_attn}
        onChange={(v) => void update({ flash_attn: v })}
      />
      {s.restart_required && (
        <div className="flex items-center gap-2 rounded-xl bg-warn-soft px-3 py-2 text-[12.5px] text-warn">
          <AlertTriangle className="h-4 w-4 shrink-0" /> Restart Orqis Studio to apply the flash attention change.
        </div>
      )}
      <div className="flex items-center gap-3 border-t border-line pt-5 text-[12.5px] text-muted">
        <Route className="h-4 w-4 shrink-0" />
        <span className="flex-1">Model routing, residency policy, preloading and approvals are on the Orchestration page.</span>
        <Button size="sm" onClick={() => setPage('orchestration')}>
          Open Orchestration
        </Button>
      </div>
    </Section>
  )
}

function Appearance(): JSX.Element {
  const theme = useApp((s) => s.theme)
  const setTheme = useApp((s) => s.setTheme)
  return (
    <Section title="Appearance">
      <Field label="Theme">
        <Segmented<ThemePref>
          value={theme}
          onChange={setTheme}
          options={[
            { id: 'light', label: 'Light', icon: Sun },
            { id: 'dark', label: 'Dark', icon: Moon },
            { id: 'system', label: 'System', icon: Laptop }
          ]}
        />
      </Field>
    </Section>
  )
}

function Privacy(): JSX.Element {
  const live = useConnection((x) => x.status === 'live')
  const toast = useApp((x) => x.toast)
  const [confirming, setConfirming] = useState(false)
  const [busy, setBusy] = useState(false)

  const clear = async (): Promise<void> => {
    setBusy(true)
    try {
      const { deleted } = await api<{ deleted: number }>('/api/conversations', { method: 'DELETE' })
      useChat.getState().newChat()
      await useChat.getState().refreshList()
      void useProjects.getState().refresh()
      toast(`Deleted ${deleted} conversation${deleted === 1 ? '' : 's'}`)
      setConfirming(false)
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e)
      toast(/\{"detail":"(.*)"\}$/s.exec(msg)?.[1] ?? msg, 'error')
    } finally {
      setBusy(false)
    }
  }

  return (
    <Section title="Privacy & data" desc="Orqis works fully offline: models run on this computer and nothing is sent anywhere.">
      <ul className="space-y-2 text-[13px] text-muted">
        <li>
          Conversations, agent runs and projects are stored in <code className="font-mono text-[12px]">.orqis/orqis.db</code>.
        </li>
        <li>
          Files agents change are copied to <code className="font-mono text-[12px]">.orqis/snapshots</code> first; restore them from Tools → Activity.
        </li>
        <li>Orqis collects no usage statistics.</li>
      </ul>
      <div className="border-t border-line pt-5">
        <Button variant="danger" disabled={!live} onClick={() => setConfirming(true)}>
          Clear all conversation history
        </Button>
        {!live && <p className="mt-2 text-[12px] text-faint">Needs the Orqis engine.</p>}
      </div>
      <Modal open={confirming} onClose={() => setConfirming(false)} title="Clear all history?" width={440}>
        <div className="space-y-4 p-5 text-[13.5px]">
          <p>Every chat and agent task, with its messages and run details, is deleted. Projects, files and model settings are kept. This can't be undone.</p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setConfirming(false)}>Cancel</Button>
            <Button variant="danger" disabled={busy} onClick={() => void clear()}>
              {busy ? 'Deleting…' : 'Delete everything'}
            </Button>
          </div>
        </div>
      </Modal>
    </Section>
  )
}

function About(): JSX.Element {
  const { status, version } = useConnection()
  return (
    <div className="flex items-center gap-4">
      <Logo className="h-12 w-12" />
      <div>
        <div className="text-[17px] font-semibold">Orqis Studio</div>
        <div className="text-[12.5px] text-muted">Version 0.1.0 · Local multi-agent AI workspace</div>
        <div className="mt-1 text-[12.5px] text-muted">
          {status === 'live'
            ? `Connected to Orqis engine ${version} at ${BACKEND_URL}. Models, chat, tools, projects and agent runs are all live.`
            : `Orqis engine not reachable at ${BACKEND_URL}. Showing sample data.`}
        </div>
      </div>
    </div>
  )
}
