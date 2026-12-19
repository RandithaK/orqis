import { useEffect, useState } from 'react'
import { AlertTriangle, Check, Download, Gauge, HardDrive, Import, Loader2, Search, SlidersHorizontal, X } from 'lucide-react'
import { StackedBar } from '@/components/charts'
import { Badge, Button, Card, CardHeader, Field, Modal, Page, PageHeader, Progress, Tabs, inputCls, type Tone } from '@/components/ui'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useModels, type DownloadInfo, type LiveModel, type LiveModelState } from '@/store/models'

const GiB = 1024 ** 3
const KV_BYTES: Record<string, number> = { f16: 2, bf16: 2, q8_0: 1.0625, q5_1: 0.75, q5_0: 0.6875, q4_1: 0.625, q4_0: 0.5625 }

const STATE: Record<LiveModelState, { label: string; tone: Tone; dot: string }> = {
  loaded: { label: 'Loaded', tone: 'green', dot: 'bg-brand' },
  loading: { label: 'Loading…', tone: 'amber', dot: 'bg-warn animate-pulse2' },
  unloading: { label: 'Unloading…', tone: 'amber', dot: 'bg-warn' },
  'on-demand': { label: 'On demand', tone: 'gray', dot: 'bg-surface-3 ring-1 ring-line' },
  downloading: { label: 'Downloading', tone: 'blue', dot: 'bg-info animate-pulse2' },
  'not-installed': { label: 'Not downloaded', tone: 'outline', dot: 'bg-transparent ring-1 ring-line' },
  error: { label: 'Error', tone: 'red', dot: 'bg-danger' }
}

export const liveStateStyle = STATE

const gb = (v: number | null | undefined, d = 1): string => (v === null || v === undefined ? '—' : `${v.toFixed(d)} GB`)

export function LiveModelsPage(): JSX.Element {
  const [tab, setTab] = useState<'installed' | 'discover' | 'storage'>('installed')
  const runtime = useModels((s) => s.runtime)
  const importFile = useModels((s) => s.importFile)
  const toast = useApp((s) => s.toast)

  return (
    <Page>
      <PageHeader
        title="Models"
        subtitle="Local GGUF models, what they cost on this machine, and which ones are loaded."
        actions={
          <>
            {runtime && (
              <Badge tone={runtime.available ? 'green' : 'red'} className="py-1">
                {runtime.provider} {runtime.version ?? ''} {runtime.available ? (runtime.version ? '· ready' : '· not verified') : '· missing'}
              </Badge>
            )}
            <label className="inline-flex h-9 cursor-pointer items-center gap-2 whitespace-nowrap rounded-xl border border-line bg-surface px-3.5 text-[13px] font-medium hover:bg-surface-2">
              <Import className="h-4 w-4" /> Import GGUF
              <input
                type="file"
                accept=".gguf"
                hidden
                onChange={(e) => {
                  const f = e.target.files?.[0]
                  e.target.value = ''
                  if (!f) return
                  const path = window.orqis?.pathForFile(f)
                  if (!path) return toast('Importing needs the desktop app (file paths are unavailable in a browser).', 'error')
                  setTab('installed')
                  void importFile(path)
                }}
              />
            </label>
          </>
        }
      />
      {runtime && (!runtime.available || !runtime.version) && (
        <div className="mb-5 flex items-start gap-3 rounded-2xl border border-danger/30 bg-danger-soft px-4 py-3 text-[13px] text-danger">
          <AlertTriangle className="mt-0.5 h-[18px] w-[18px] shrink-0" />
          <div>
            <strong className="font-semibold">The inference runtime isn't ready.</strong> {runtime.detail}
            {runtime.available && ' llama-server is installed but could not be started — Windows may be blocking it (Smart App Control).'}
          </div>
        </div>
      )}
      <BudgetBar />
      <Tabs
        className="mb-5 max-w-[420px]"
        value={tab}
        onChange={setTab}
        tabs={[
          { id: 'installed', label: 'Models' },
          { id: 'discover', label: 'Discover' },
          { id: 'storage', label: 'Storage' }
        ]}
      />
      {tab === 'installed' && <ModelList />}
      {tab === 'discover' && <Discover />}
      {tab === 'storage' && <Storage />}
    </Page>
  )
}

function BudgetBar(): JSX.Element {
  const models = useModels((s) => s.models)
  const budget = useModels((s) => s.budgetGb)
  const resident = models.filter((m) => m.state === 'loaded' || m.state === 'loading')
  const colors = ['var(--series-1)', 'var(--series-2)', 'var(--series-3)']
  return (
    <Card className="mb-5 px-5 py-4">
      <div className="mb-2.5 flex items-baseline justify-between text-[13px]">
        <span className="font-medium">VRAM budget</span>
        <span className="tabular text-muted">
          {resident.length ? `${resident.map((m) => m.name).join(' + ')} · ` : 'Nothing loaded · '}
          {resident.reduce((s, m) => s + (m.vram_gb ?? 0), 0).toFixed(1)} of {budget} GB committed
        </span>
      </div>
      <StackedBar segments={resident.map((m, i) => ({ name: m.name, value: m.vram_gb ?? 0, color: colors[i % 3] }))} total={budget} />
    </Card>
  )
}

function DownloadProgress({ d, onCancel }: { d: DownloadInfo; onCancel: () => void }): JSX.Element {
  const pct = d.total ? (d.received / d.total) * 100 : 0
  return (
    <div className="w-[220px]">
      <div className="tabular mb-1 flex justify-between text-[11.5px] text-muted">
        <span>
          {(d.received / GiB).toFixed(2)} / {d.total ? (d.total / GiB).toFixed(2) : '?'} GB
        </span>
        <span>{(d.bytes_per_s / 1024 ** 2).toFixed(1)} MB/s</span>
      </div>
      <div className="flex items-center gap-2">
        <Progress value={pct} className="flex-1" />
        <button onClick={onCancel} aria-label="Cancel download" className="rounded p-0.5 text-muted hover:text-danger">
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
    </div>
  )
}

function ModelList(): JSX.Element {
  const models = useModels((s) => s.models)
  const pending = useModels((s) => s.pending)
  const { load, unload, profile, download, cancelDownload } = useModels.getState()
  const [configuring, setConfiguring] = useState<LiveModel | null>(null)

  if (!models.length) return <Card className="p-8 text-center text-[13px] text-muted">No models configured. Add some to configs/models.yaml or import a GGUF file.</Card>

  return (
    <div className="space-y-3">
      {models.map((m) => {
        const st = STATE[m.state]
        const busy = pending[m.id]
        const p = m.profile
        return (
          <Card key={m.id} className="px-5 py-4">
            <div className="flex items-center gap-4">
              <span className={cn('h-2.5 w-2.5 shrink-0 rounded-full', st.dot)} />
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[14.5px] font-semibold">{m.name}</span>
                  {m.params && !m.name.includes(m.params) && <Badge tone="outline">{m.params}</Badge>}
                  <Badge tone={st.tone}>{st.label}</Badge>
                  {m.configured && <span className="text-[11.5px] text-faint">role: {m.id}</span>}
                </div>
                <div className="mt-0.5 truncate font-mono text-[11.5px] text-muted">
                  {m.file}
                  {m.quant && ` · ${m.quant}`}
                  {m.architecture && ` · ${m.architecture}`}
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                {m.installed ? (
                  <>
                    <Button size="sm" variant="ghost" icon={m.profiling ? Loader2 : Gauge} disabled={m.profiling || !!busy} onClick={() => void profile(m.id)} className={m.profiling ? '[&>svg]:animate-spin' : ''}>
                      {m.profiling ? 'Profiling…' : 'Profile'}
                    </Button>
                    <Button size="sm" variant="ghost" icon={SlidersHorizontal} onClick={() => setConfiguring(m)}>
                      Configure
                    </Button>
                    {m.state === 'loaded' ? (
                      <Button size="sm" className="w-[84px]" disabled={!!busy || m.profiling} onClick={() => void unload(m.id)}>
                        {busy === 'unload' ? 'Unloading' : 'Unload'}
                      </Button>
                    ) : (
                      <Button size="sm" variant="soft" className="w-[84px]" disabled={!!busy || m.profiling || m.state === 'loading'} onClick={() => void load(m.id)}>
                        {busy === 'load' || m.state === 'loading' ? <Loader2 className="h-4 w-4 animate-spin" /> : 'Load'}
                      </Button>
                    )}
                  </>
                ) : m.download ? (
                  <DownloadProgress d={m.download} onCancel={() => void cancelDownload(m.id)} />
                ) : m.source ? (
                  <Button size="sm" variant="soft" icon={Download} onClick={() => void download(m.id)}>
                    Download
                  </Button>
                ) : null}
              </div>
            </div>
            {m.state === 'error' && m.error && (
              <pre className="mt-3 max-h-28 overflow-auto whitespace-pre-wrap rounded-lg bg-danger-soft px-3 py-2 font-mono text-[11.5px] text-danger">{m.error}</pre>
            )}
            <div className="mt-3 flex flex-wrap items-end gap-x-6 gap-y-2 border-t border-line pl-[26px] pt-3">
              <div className="flex flex-1 flex-wrap gap-1">
                {m.caps.map((c) => (
                  <Badge key={c} tone="gray" className="py-0.5 text-[11px]">
                    {c}
                  </Badge>
                ))}
                {!m.configured && <span className="text-[11.5px] text-faint">Not assigned to a role yet</span>}
              </div>
              <dl className="tabular flex gap-6 text-[12.5px]">
                <Stat k="Disk" v={gb(m.size_gb)} />
                <Stat k={`VRAM${m.vram_source === 'estimated' ? ' (est.)' : ''}`} v={gb(m.vram_gb)} />
                <Stat k="Context" v={`${(m.ctx / 1024).toFixed(0)}k`} />
                <Stat k="Speed" v={p?.tok_s ? `${p.tok_s} tok/s` : '—'} />
                <Stat k="First token" v={p?.ttft_ms ? `${p.ttft_ms} ms` : '—'} />
                <Stat k="Load" v={p?.load_s ? `${p.load_s}s` : '—'} />
              </dl>
            </div>
          </Card>
        )
      })}
      <p className="px-1 text-[12px] text-faint">Speed, first-token latency, load time and measured VRAM come from Profile, which runs a short fixed prompt on this machine.</p>
      {configuring && <ConfigureModal model={configuring} onClose={() => setConfiguring(null)} />}
    </div>
  )
}

function Stat({ k, v }: { k: string; v: string }): JSX.Element {
  return (
    <div className="whitespace-nowrap">
      <dt className="text-muted">{k}</dt>
      <dd className="mt-0.5 font-medium">{v}</dd>
    </div>
  )
}

function ConfigureModal({ model, onClose }: { model: LiveModel; onClose: () => void }): JSX.Element {
  const runtime = useModels((s) => s.runtime)
  const configure = useModels((s) => s.configure)
  const maxCtx = model.ctx_train ?? 32768
  const layers = model.layers ?? 99
  const [ctx, setCtx] = useState(model.ctx)
  const [gpuLayers, setGpuLayers] = useState(Math.min(model.overrides.gpu_layers ?? runtime?.default_gpu_layers ?? 99, layers))
  const kvBytes = KV_BYTES[runtime?.kv_cache_type ?? 'f16'] ?? 2
  const onGpu = Math.min(1, gpuLayers / layers)
  const weights = (model.size_gb ?? 0) * onGpu
  const kv = model.kv_values_per_token ? (model.kv_values_per_token * ctx * kvBytes * onGpu) / GiB : null
  const total = weights + (kv ?? 0) + (runtime?.vram_overhead_gb ?? 0.35)

  return (
    <Modal open onClose={onClose} title={`Configure ${model.name}`}>
      <div className="space-y-5 p-5">
        <Field label={`Context length — ${ctx.toLocaleString()} tokens`} hint={`Trained up to ${maxCtx.toLocaleString()}. More context lets agents see more, but the KV cache grows linearly.`}>
          <input type="range" min={2048} max={maxCtx} step={1024} value={ctx} onChange={(e) => setCtx(+e.target.value)} className="w-full" />
        </Field>
        <Field label={`GPU layers — ${gpuLayers >= layers ? `all ${layers}` : `${gpuLayers} of ${layers}`}`} hint="Layers left on the CPU save VRAM but run much slower.">
          <input type="range" min={0} max={layers} value={gpuLayers} onChange={(e) => setGpuLayers(+e.target.value)} className="w-full" />
        </Field>
        <div className="rounded-xl bg-surface-2 px-4 py-3 text-[12.5px]">
          <Row k="Weights on GPU" v={gb(weights, 2)} />
          <Row k={`KV cache (${runtime?.kv_cache_type ?? 'f16'})`} v={kv === null ? 'unknown' : gb(kv, 2)} />
          <Row k="Runtime overhead" v={gb(runtime?.vram_overhead_gb ?? 0.35, 2)} />
          <div className="mt-1 flex justify-between border-t border-line pt-1 font-semibold">
            <span>Estimated VRAM</span>
            <span className="tabular">{gb(total, 2)}</span>
          </div>
        </div>
        <p className="text-[12px] text-muted">Changes apply the next time the model loads. Re-run Profile afterwards to measure the real cost.</p>
        <div className="flex justify-end gap-2">
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            onClick={() => {
              void configure(model.id, { ctx, gpu_layers: gpuLayers >= layers ? 99 : gpuLayers })
              onClose()
            }}
          >
            Save
          </Button>
        </div>
      </div>
    </Modal>
  )
}

function Row({ k, v }: { k: string; v: string }): JSX.Element {
  return (
    <div className="flex justify-between">
      <span className="text-muted">{k}</span>
      <span className="tabular font-medium">{v}</span>
    </div>
  )
}

function Discover(): JSX.Element {
  const catalog = useModels((s) => s.catalog)
  const budget = useModels((s) => s.budgetGb)
  const { downloadCatalog, cancelDownload, refreshCatalog } = useModels.getState()
  const [q, setQ] = useState('')
  useEffect(() => void refreshCatalog(), [refreshCatalog])
  const list = catalog.filter((c) => `${c.name} ${c.publisher} ${c.caps.join(' ')}`.toLowerCase().includes(q.toLowerCase()))
  return (
    <div>
      <div className="relative mb-4 max-w-[420px]">
        <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-faint" />
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search models, publishers or capabilities…" className={cn(inputCls, 'pl-9')} />
      </div>
      <div className="grid grid-cols-2 gap-4 xl:grid-cols-3">
        {list.map((c) => (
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
              {c.size_gb} GB · {(c.ctx / 1024).toFixed(0)}k context · <span className="font-mono text-[11.5px]">{c.repo}</span>
              {c.size_gb + 0.5 > budget && <div className="mt-1.5 text-warn">Larger than your {budget} GB VRAM budget: it will only run partly on the CPU.</div>}
            </div>
            <div className="mt-4">
              {c.download ? (
                <DownloadProgress d={c.download} onCancel={() => void cancelDownload(`catalog:${c.id}`)} />
              ) : c.installed ? (
                <Badge tone="green" icon={Check}>
                  Downloaded
                </Badge>
              ) : (
                <Button size="sm" variant="soft" icon={Download} onClick={() => void downloadCatalog(c.id)}>
                  Download
                </Button>
              )}
            </div>
          </Card>
        ))}
      </div>
    </div>
  )
}

function Storage(): JSX.Element {
  const storage = useModels((s) => s.storage)
  const models = useModels((s) => s.models)
  const refreshStorage = useModels((s) => s.refreshStorage)
  useEffect(() => void refreshStorage(), [refreshStorage])
  if (!storage) return <Card className="p-8 text-center text-[13px] text-muted">Loading…</Card>
  const colors = ['var(--series-1)', 'var(--series-2)', 'var(--series-3)']
  const top = [...storage.files].sort((a, b) => b.size_gb - a.size_gb)
  const segments = [
    ...top.slice(0, 3).map((f, i) => ({ name: models.find((m) => m.id === f.model_id)?.name ?? f.file, value: f.size_gb, color: colors[i] })),
    ...(top.length > 3 ? [{ name: 'Other', value: top.slice(3).reduce((s, f) => s + f.size_gb, 0), color: 'rgb(var(--faint))' }] : [])
  ]
  return (
    <div className="grid grid-cols-3 gap-4">
      <Card className="col-span-2">
        <CardHeader icon={HardDrive} title="Model files" subtitle={storage.directory} />
        <div className="px-5 pb-5 pt-4">
          <StackedBar segments={segments} total={Math.max(storage.used_gb, 1)} showFree={false} />
        </div>
      </Card>
      <Card className="p-5">
        <div className="text-[13px] text-muted">Used by models</div>
        <div className="tabular mt-1 text-[28px] font-semibold tracking-[-0.02em]">{storage.used_gb.toFixed(1)} GB</div>
        <div className="text-[12.5px] text-muted">
          {storage.disk_free_gb.toFixed(0)} GB free of {storage.disk_total_gb.toFixed(0)} GB on this drive
        </div>
      </Card>
      <Card className="col-span-3">
        <table className="w-full text-[13px]">
          <thead>
            <tr className="border-b border-line text-left text-[12px] text-muted">
              <th className="px-5 py-2.5 font-medium">File</th>
              <th className="px-5 py-2.5 font-medium">Model</th>
              <th className="px-5 py-2.5 text-right font-medium">Size</th>
            </tr>
          </thead>
          <tbody className="tabular">
            {storage.files.map((f) => (
              <tr key={f.file} className="border-b border-line last:border-0">
                <td className="px-5 py-2.5 font-mono text-[12px]">{f.file}</td>
                <td className="px-5 py-2.5">{f.partial ? <Badge tone="amber">partial download</Badge> : models.find((m) => m.id === f.model_id)?.name ?? '—'}</td>
                <td className="px-5 py-2.5 text-right">{f.size_gb.toFixed(2)} GB</td>
              </tr>
            ))}
          </tbody>
        </table>
      </Card>
    </div>
  )
}

