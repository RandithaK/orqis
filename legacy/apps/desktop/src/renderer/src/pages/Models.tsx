import { useState } from 'react'
import { create } from 'zustand'
import { Check, Download, Gauge, HardDrive, Import, Loader2, Search, SlidersHorizontal, Trash2 } from 'lucide-react'
import { StackedBar } from '@/components/charts'
import { Badge, Button, Card, CardHeader, Field, Modal, Page, PageHeader, Progress, Tabs, inputCls } from '@/components/ui'
import { CATALOG, MODELS } from '@/data/mock'
import type { Model } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { LiveModelsPage } from './LiveModels'
import { useRun } from '@/store/run'
import { RESIDENCY } from '@/workspace/LivePanel'

/** Download/import state lives outside the page so it survives navigation. */
interface DownloadState {
  progress: Record<string, number>
  installed: string[]
  imported: { name: string; sizeGB: number }[]
  start: (id: string) => void
  importFile: (name: string, sizeGB: number) => void
}

const useDownloads = create<DownloadState>((set, get) => ({
  progress: {},
  installed: [],
  imported: [],
  start: (id) => {
    set({ progress: { ...get().progress, [id]: 0 } })
    const timer = setInterval(() => {
      const p = (get().progress[id] ?? 0) + 3 + Math.random() * 5
      if (p >= 100) {
        clearInterval(timer)
        const { [id]: _, ...rest } = get().progress
        set({ progress: rest, installed: [...get().installed, id] })
        useApp.getState().toast(`${CATALOG.find((c) => c.id === id)?.name} downloaded`)
      } else set({ progress: { ...get().progress, [id]: p } })
    }, 300)
  },
  importFile: (name, sizeGB) => set({ imported: [...get().imported, { name, sizeGB }] })
}))

export function ModelsPage(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  return live ? <LiveModelsPage /> : <DemoModelsPage />
}

/** Demo mode: simulated models, downloads and profiles. */
function DemoModelsPage(): JSX.Element {
  const [tab, setTab] = useState<'installed' | 'discover' | 'storage'>('installed')
  const importFile = useDownloads((s) => s.importFile)
  const toast = useApp((s) => s.toast)
  return (
    <Page>
      <PageHeader
        title="Models"
        subtitle="Local GGUF models, their capability profiles and how they are loaded."
        actions={
          <label className="inline-flex h-9 cursor-pointer items-center gap-2 rounded-xl border border-line bg-surface px-3.5 text-[13px] font-medium hover:bg-surface-2">
            <Import className="h-4 w-4" /> Import GGUF
            <input
              type="file"
              accept=".gguf"
              hidden
              onChange={(e) => {
                const f = e.target.files?.[0]
                if (!f) return
                importFile(f.name, f.size / 1e9)
                toast(`Imported ${f.name}`)
                setTab('installed')
                e.target.value = ''
              }}
            />
          </label>
        }
      />
      <Tabs
        className="mb-5 max-w-[420px]"
        value={tab}
        onChange={setTab}
        tabs={[
          { id: 'installed', label: 'Installed' },
          { id: 'discover', label: 'Discover' },
          { id: 'storage', label: 'Storage' }
        ]}
      />
      {tab === 'installed' && <Installed />}
      {tab === 'discover' && <Discover />}
      {tab === 'storage' && <Storage />}
    </Page>
  )
}

function Installed(): JSX.Element {
  const residency = useRun((s) => s.residency)
  const setResidency = useRun((s) => s.setResidency)
  const imported = useDownloads((s) => s.imported)
  const installed = useDownloads((s) => s.installed)
  const toast = useApp((s) => s.toast)
  const [configuring, setConfiguring] = useState<Model | null>(null)
  const [profiling, setProfiling] = useState<string | null>(null)

  const profile = (m: Model): void => {
    setProfiling(m.id)
    setTimeout(() => {
      setProfiling(null)
      toast(`${m.name}: ${m.tokS} tok/s · ${m.ttftMs} ms to first token · ${m.loadSec}s load`)
    }, 1800)
  }

  return (
    <div className="space-y-3">
      {MODELS.map((m) => {
        const r = residency[m.id] ?? 'on-demand'
        const st = RESIDENCY[r]
        return (
          <Card key={m.id} className="px-5 py-4">
            <div className="flex items-center gap-4">
              <span className={cn('h-2.5 w-2.5 shrink-0 rounded-full', st.dot)} />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <span className="text-[14.5px] font-semibold">{m.name}</span>
                  <Badge tone="outline">{m.params}</Badge>
                  <Badge tone={st.tone}>{st.label}</Badge>
                </div>
                <div className="mt-0.5 truncate text-[12.5px] text-muted">
                  {m.base} · {m.quant}
                </div>
              </div>
              <div className="flex shrink-0 gap-1.5">
                <Button size="sm" variant="ghost" icon={profiling === m.id ? Loader2 : Gauge} disabled={profiling !== null} onClick={() => profile(m)} className={profiling === m.id ? '[&>svg]:animate-spin' : ''}>
                  Profile
                </Button>
                <Button size="sm" variant="ghost" icon={SlidersHorizontal} onClick={() => setConfiguring(m)}>
                  Configure
                </Button>
                {r === 'loaded' ? (
                  <Button size="sm" className="w-[76px]" onClick={() => setResidency(m.id, false)}>
                    Unload
                  </Button>
                ) : (
                  <Button size="sm" variant="soft" className="w-[76px]" disabled={r === 'loading'} onClick={() => setResidency(m.id, true)}>
                    {r === 'loading' ? 'Loading' : 'Load'}
                  </Button>
                )}
              </div>
            </div>
            <div className="mt-3 flex items-end gap-6 border-t border-line pl-[26px] pt-3">
              <div className="flex flex-1 flex-wrap gap-1">
                {m.caps.map((c) => (
                  <Badge key={c} tone="gray" className="py-0.5 text-[11px]">
                    {c}
                  </Badge>
                ))}
              </div>
              <dl className="tabular flex gap-6 text-[12.5px]">
                {[
                  ['Disk', `${m.sizeGB} GB`],
                  ['VRAM', `${m.memGB} GB`],
                  ['Context', `${(m.ctx / 1024).toFixed(0)}k`],
                  ['Speed', `${m.tokS} tok/s`],
                  ['Load', `${m.loadSec}s`]
                ].map(([k, v]) => (
                  <div key={k} className="whitespace-nowrap">
                    <dt className="text-muted">{k}</dt>
                    <dd className="mt-0.5 font-medium">{v}</dd>
                  </div>
                ))}
              </dl>
            </div>
          </Card>
        )
      })}
      {[...installed.map((id) => CATALOG.find((c) => c.id === id)!).map((c) => ({ name: c.name, sizeGB: c.sizeGB })), ...imported].map((x) => (
        <Card key={x.name} className="flex items-center gap-5 px-5 py-4">
          <span className="h-2.5 w-2.5 shrink-0 rounded-full bg-surface-3 ring-1 ring-line" />
          <div className="flex-1">
            <div className="text-[14.5px] font-semibold">{x.name}</div>
            <div className="text-[12.5px] text-muted">{x.sizeGB.toFixed(1)} GB · not profiled yet — Orqis won't route to it until it has a capability profile</div>
          </div>
          <Button size="sm" icon={Gauge} onClick={() => toast(`Profiling ${x.name}… this takes about a minute`)}>
            Build profile
          </Button>
        </Card>
      ))}
      {configuring && <ConfigureModal model={configuring} onClose={() => setConfiguring(null)} />}
    </div>
  )
}

function ConfigureModal({ model, onClose }: { model: Model; onClose: () => void }): JSX.Element {
  const toast = useApp((s) => s.toast)
  const [quant, setQuant] = useState(model.quant)
  const [ctx, setCtx] = useState(model.ctx)
  const [layers, setLayers] = useState(99)
  const params = parseFloat(model.params)
  const bits: Record<string, number> = { Q3_K_M: 3.9, Q4_K_M: 4.8, Q5_K_M: 5.7, Q6_K: 6.6, Q8_0: 8.5 }
  const weights = (params * bits[quant]) / 8
  const kv = (ctx / 32768) * params * 0.11
  return (
    <Modal open onClose={onClose} title={`Configure ${model.name}`}>
      <div className="space-y-5 p-5">
        <Field label="Quantisation" hint="Lower bit-widths use less memory but reduce quality.">
          <div className="flex gap-1.5">
            {Object.keys(bits).map((q) => (
              <button key={q} onClick={() => setQuant(q)} className={cn('flex-1 rounded-lg border py-1.5 font-mono text-[12px]', quant === q ? 'border-brand bg-brand-soft text-brand-ink' : 'border-line hover:bg-surface-2')}>
                {q}
              </button>
            ))}
          </div>
        </Field>
        <Field label={`Context length — ${ctx.toLocaleString()} tokens`}>
          <input type="range" min={2048} max={32768} step={2048} value={ctx} onChange={(e) => setCtx(+e.target.value)} className="w-full" />
        </Field>
        <Field label={`GPU layers — ${layers === 99 ? 'all' : layers}`} hint="Layers not on the GPU run on the CPU (slower, saves VRAM).">
          <input type="range" min={0} max={99} value={layers} onChange={(e) => setLayers(+e.target.value)} className="w-full" />
        </Field>
        <div className="rounded-xl bg-surface-2 px-4 py-3 text-[12.5px]">
          <div className="flex justify-between">
            <span className="text-muted">Estimated weights</span>
            <span className="tabular font-medium">{weights.toFixed(1)} GB</span>
          </div>
          <div className="mt-1 flex justify-between">
            <span className="text-muted">Estimated KV cache</span>
            <span className="tabular font-medium">{kv.toFixed(2)} GB</span>
          </div>
          <div className="mt-1 flex justify-between border-t border-line pt-1">
            <span className="text-muted">On GPU</span>
            <span className="tabular font-semibold">{((weights * Math.min(layers, 32)) / 32 + kv).toFixed(1)} GB</span>
          </div>
        </div>
        <div className="flex justify-end gap-2">
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            onClick={() => {
              toast(`${model.name} will reload with ${quant}, ${ctx.toLocaleString()} ctx`)
              onClose()
            }}
          >
            Apply
          </Button>
        </div>
      </div>
    </Modal>
  )
}

function Discover(): JSX.Element {
  const [q, setQ] = useState('')
  const progress = useDownloads((s) => s.progress)
  const installed = useDownloads((s) => s.installed)
  const start = useDownloads((s) => s.start)
  const vramLimit = useApp((s) => s.settings.vramLimit)
  const list = CATALOG.filter((c) => `${c.name} ${c.publisher} ${c.caps.join(' ')}`.toLowerCase().includes(q.toLowerCase()))
  return (
    <div>
      <div className="relative mb-4 max-w-[420px]">
        <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-faint" />
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search models, publishers or capabilities…" className={cn(inputCls, 'pl-9')} />
      </div>
      <div className="grid grid-cols-2 gap-4 xl:grid-cols-3">
        {list.map((c) => {
          const p = progress[c.id]
          const done = installed.includes(c.id)
          const tooBig = c.sizeGB + 0.6 > vramLimit
          return (
            <Card key={c.id} className="flex flex-col p-5">
              <div className="text-[14.5px] font-semibold">{c.name}</div>
              <div className="text-[12.5px] text-muted">
                {c.publisher} · {c.params} · {c.quant}
              </div>
              <div className="mt-3 flex flex-wrap gap-1">
                {c.caps.map((x) => (
                  <Badge key={x} tone="gray" className="py-0.5 text-[11px]">
                    {x}
                  </Badge>
                ))}
              </div>
              <div className="mt-3 flex-1 text-[12.5px] text-muted">
                {c.sizeGB} GB · {(c.ctx / 1024).toFixed(0)}k context · {c.downloads} downloads
                {tooBig && <div className="mt-1.5 text-warn">Larger than your {vramLimit} GB VRAM budget — will partially run on CPU.</div>}
              </div>
              <div className="mt-4">
                {p !== undefined ? (
                  <div>
                    <div className="tabular mb-1 flex justify-between text-[12px] text-muted">
                      <span>Downloading…</span>
                      <span>{Math.floor(p)}%</span>
                    </div>
                    <Progress value={p} />
                  </div>
                ) : done ? (
                  <Badge tone="green" icon={Check}>
                    Installed
                  </Badge>
                ) : (
                  <Button size="sm" variant="soft" icon={Download} onClick={() => start(c.id)}>
                    Download
                  </Button>
                )}
              </div>
            </Card>
          )
        })}
      </div>
    </div>
  )
}

function Storage(): JSX.Element {
  const installed = useDownloads((s) => s.installed)
  const toast = useApp((s) => s.toast)
  const extra = installed.reduce((s, id) => s + (CATALOG.find((c) => c.id === id)?.sizeGB ?? 0), 0)
  const colors = ['var(--series-1)', 'var(--series-2)', 'var(--series-3)']
  const segments = [...MODELS.map((m, i) => ({ name: m.name, value: m.sizeGB, color: colors[i] })), ...(extra ? [{ name: 'Downloaded', value: extra, color: 'rgb(var(--faint))' }] : [])]
  const total = 64
  return (
    <div className="grid grid-cols-3 gap-4">
      <Card className="col-span-2">
        <CardHeader icon={HardDrive} title="Model storage" subtitle="models\ · 64 GB allocated on drive C:" />
        <div className="px-5 pb-5 pt-4">
          <StackedBar segments={segments} total={total} />
        </div>
      </Card>
      <Card className="p-5">
        <div className="text-[13px] text-muted">Used by models</div>
        <div className="tabular mt-1 text-[28px] font-semibold tracking-[-0.02em]">{segments.reduce((s, x) => s + x.value, 0).toFixed(1)} GB</div>
        <div className="text-[12.5px] text-muted">of {total} GB allocated</div>
        <Button size="sm" className="mt-4" icon={Trash2} onClick={() => toast('No unused model files found')}>
          Clean up unused files
        </Button>
      </Card>
      <Card className="col-span-3">
        <table className="w-full text-[13px]">
          <thead>
            <tr className="border-b border-line text-left text-[12px] text-muted">
              <th className="px-5 py-2.5 font-medium">File</th>
              <th className="px-5 py-2.5 font-medium">Quantisation</th>
              <th className="px-5 py-2.5 text-right font-medium">Size</th>
            </tr>
          </thead>
          <tbody className="tabular">
            {MODELS.map((m) => (
              <tr key={m.id} className="border-b border-line last:border-0">
                <td className="px-5 py-2.5 font-mono text-[12.5px]">{m.base.toLowerCase().replace(/[^a-z0-9.]+/g, '-')}.{m.quant}.gguf</td>
                <td className="px-5 py-2.5">{m.quant}</td>
                <td className="px-5 py-2.5 text-right">{m.sizeGB.toFixed(1)} GB</td>
              </tr>
            ))}
          </tbody>
        </table>
      </Card>
    </div>
  )
}
