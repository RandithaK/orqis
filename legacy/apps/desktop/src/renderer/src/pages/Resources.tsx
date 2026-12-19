import { AlertTriangle, Cpu, Gauge, Layers, MemoryStick, MonitorCog, SlidersHorizontal, Thermometer, Zap } from 'lucide-react'
import { LineChart, StackedBar } from '@/components/charts'
import { Badge, Card, CardHeader, Field, Page, PageHeader } from '@/components/ui'
import { MODELS } from '@/data/mock'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { fmt, useResources } from '@/store/resources'
import { useRun, VRAM_OVERHEAD_GB } from '@/store/run'

export function ResourcesPage(): JSX.Element {
  const m = useResources()
  const settings = useApp((s) => s.settings)
  const update = useApp((s) => s.updateSettings)
  const live = useConnection((s) => s.status === 'live')
  const system = useConnection((s) => s.system)
  const vramPct = m.vram === null ? 0 : (m.vram / settings.vramLimit) * 100
  const ramPct = (m.ram / settings.ramLimit) * 100

  return (
    <Page>
      <PageHeader
        title="Resources"
        subtitle="Live hardware usage and the memory footprint of resident models."
        actions={<Badge tone={live ? 'green' : 'amber'}>{live ? 'Live from this machine' : 'Demo data'}</Badge>}
      />
      {(vramPct > 92 || ramPct > 92) && (
        <div className="mb-5 flex items-center gap-3 rounded-2xl border border-warn/30 bg-warn-soft px-4 py-3 text-[13px] text-warn">
          <AlertTriangle className="h-[18px] w-[18px] shrink-0" />
          <span>
            <strong className="font-semibold">Memory pressure.</strong>{' '}
            {vramPct > 92 ? `VRAM is at ${Math.round(vramPct)}% of your ${settings.vramLimit} GB limit.` : `RAM is at ${Math.round(ramPct)}% of your limit.`} Orqis will evict idle models
            before loading new ones.
          </span>
        </div>
      )}
      <div className="mb-5 grid grid-cols-4 gap-4">
        <Tile icon={MonitorCog} label="VRAM" value={fmt(m.vram, 1, ' GB')} sub={m.vram === null ? 'No NVIDIA GPU detected' : `${Math.round(vramPct)}% of ${settings.vramLimit} GB limit`} />
        <Tile icon={MemoryStick} label="RAM" value={`${m.ram.toFixed(1)} GB`} sub={`${Math.round(ramPct)}% of ${settings.ramLimit} GB limit`} />
        <Tile
          icon={Zap}
          label="Inference speed"
          value={m.tokS ? `${m.tokS.toFixed(0)} tok/s` : 'Idle'}
          sub={m.ttftMs === null ? 'No model running' : `${Math.round(m.ttftMs)} ms to first token`}
        />
        <Tile
          icon={Thermometer}
          label="GPU temperature"
          value={fmt(m.gpuTemp, 0, '°C')}
          sub={`${m.gpuPower !== null ? `${m.gpuPower.toFixed(0)} W · ` : ''}CPU ${fmt(m.cpuTemp, 0, '°C')}`}
        />
      </div>
      <div className="mb-5 grid grid-cols-2 gap-4">
        <ChartCard icon={Gauge} title="GPU utilisation" value={fmt(m.gpu, 0, '%')}>
          <LineChart label="GPU utilisation" values={m.history.gpu} max={100} unit="%" />
        </ChartCard>
        <ChartCard icon={Cpu} title="CPU utilisation" value={`${Math.round(m.cpu)}%`}>
          <LineChart label="CPU utilisation" values={m.history.cpu} max={100} unit="%" />
        </ChartCard>
        <ChartCard icon={MonitorCog} title="VRAM in use" value={fmt(m.vram, 1, ' GB')}>
          <LineChart label="VRAM" values={m.history.vram} max={Math.ceil(system?.gpu?.vram_total_gb ?? settings.vramLimit)} unit=" GB" digits={1} />
        </ChartCard>
        <ChartCard icon={Zap} title="Inference speed" value={m.tokS ? `${m.tokS.toFixed(0)} tok/s` : 'Idle'}>
          <LineChart label="Tokens per second" values={m.history.tokS} max={100} unit=" tok/s" />
        </ChartCard>
      </div>
      <div className="grid grid-cols-3 gap-4">
        {live ? <GpuMemoryLive /> : <VramByModelDemo />}
        <Card>
          <CardHeader icon={SlidersHorizontal} title="Memory limits" subtitle="Orqis never schedules beyond these budgets" />
          <div className="space-y-5 px-5 pb-5 pt-4">
            <Field label={`VRAM budget — ${settings.vramLimit} GB`}>
              <input type="range" min={4} max={24} step={1} value={settings.vramLimit} onChange={(e) => update({ vramLimit: +e.target.value })} className="w-full" />
            </Field>
            <Field label={`RAM budget — ${settings.ramLimit} GB`}>
              <input type="range" min={8} max={64} step={4} value={settings.ramLimit} onChange={(e) => update({ ramLimit: +e.target.value })} className="w-full" />
            </Field>
            <p className="rounded-xl bg-surface-2 px-3 py-2.5 text-[12px] text-muted">
              {system ? (
                <>
                  Detected: {system.gpu ? `${system.gpu.name} (${system.gpu.vram_total_gb.toFixed(1)} GB, driver ${system.gpu.driver ?? '?'})` : 'no NVIDIA GPU'} ·{' '}
                  {system.ram_total_gb.toFixed(0)} GB RAM · {system.cpu_name} ({system.cpu_cores} cores / {system.cpu_threads} threads).
                  {system.os.startsWith('Windows') && ' CPU temperature is not exposed on Windows.'}
                </>
              ) : (
                'Hardware details appear when the Orqis engine is running.'
              )}
            </p>
          </div>
        </Card>
      </div>
    </Page>
  )
}

/** Real GPU memory: total usage plus processes on the GPU (per-process VRAM isn't reported under Windows WDDM). */
function GpuMemoryLive(): JSX.Element {
  const m = useResources()
  const system = useConnection((s) => s.system)
  const total = system?.gpu?.vram_total_gb ?? 8
  return (
    <Card className="col-span-2">
      <CardHeader icon={Layers} title="GPU memory" subtitle={m.vram === null ? 'No NVIDIA GPU detected' : `${m.vram.toFixed(2)} of ${total.toFixed(1)} GB in use, all processes`} />
      <div className="px-5 pb-4 pt-4">
        <StackedBar segments={[{ name: 'In use', value: m.vram ?? 0, color: 'var(--series-1)' }]} total={total} />
      </div>
      <div className="border-t border-line px-5 py-3">
        <div className="mb-2 text-[12px] font-medium text-muted">Processes using the GPU</div>
        {m.gpuProcesses.length ? (
          <ul className="space-y-1 text-[12.5px]">
            {m.gpuProcesses.map((p) => (
              <li key={p.pid} className="tabular flex justify-between gap-3">
                <span className="truncate">{p.name ?? 'Unknown process'}</span>
                <span className="shrink-0 text-muted">
                  PID {p.pid}
                  {p.vram_mb !== null && ` · ${p.vram_mb.toFixed(0)} MB`}
                </span>
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-[12.5px] text-muted">No processes are using the GPU right now.</p>
        )}
        <p className="mt-3 text-[11.5px] text-faint">A per-model breakdown appears once Orqis loads models itself.</p>
      </div>
    </Card>
  )
}

/** Demo mode: VRAM split by the simulated resident models. */
function VramByModelDemo(): JSX.Element {
  const m = useResources()
  const settings = useApp((s) => s.settings)
  const residency = useRun((s) => s.residency)
  const decisions = useRun((s) => s.decisions)
  const vram = m.vram ?? 0
  const colors = ['var(--series-1)', 'var(--series-2)', 'var(--series-3)']
  const resident = (id: string): boolean => residency[id] === 'loaded' || residency[id] === 'loading'
  const modelsGB = MODELS.filter((x) => resident(x.id)).reduce((s, x) => s + x.memGB, 0)
  const segments = [
    { name: 'Runtime & KV cache', value: VRAM_OVERHEAD_GB + Math.max(0, vram - VRAM_OVERHEAD_GB - modelsGB), color: 'rgb(var(--faint))' },
    ...MODELS.map((x, i) => ({ name: x.name, value: resident(x.id) ? x.memGB : 0, color: colors[i] })).filter((s) => s.value > 0)
  ]
  return (
    <Card className="col-span-2">
      <CardHeader icon={Layers} title="VRAM by model" subtitle={`${vram.toFixed(1)} of ${settings.vramLimit} GB`} />
      <div className="px-5 pb-5 pt-4">
        <StackedBar segments={segments} total={settings.vramLimit} />
      </div>
      <table className="w-full border-t border-line text-[13px]">
        <thead>
          <tr className="text-left text-[12px] text-muted">
            <th className="px-5 py-2.5 font-medium">Model</th>
            <th className="px-5 py-2.5 text-right font-medium">Memory</th>
            <th className="px-5 py-2.5 text-right font-medium">Speed</th>
            <th className="px-5 py-2.5 text-right font-medium">First token</th>
            <th className="px-5 py-2.5 text-right font-medium">Load time</th>
            <th className="px-5 py-2.5 text-right font-medium">Switches</th>
          </tr>
        </thead>
        <tbody className="tabular">
          {MODELS.map((x) => (
            <tr key={x.id} className="border-t border-line">
              <td className="px-5 py-2.5">
                {x.name}
              </td>
              <td className="px-5 py-2.5 text-right">{x.memGB} GB</td>
              <td className="px-5 py-2.5 text-right">{x.tokS} tok/s</td>
              <td className="px-5 py-2.5 text-right">{x.ttftMs} ms</td>
              <td className="px-5 py-2.5 text-right">{x.loadSec}s</td>
              <td className="px-5 py-2.5 text-right">{decisions.filter((d) => d.modelId === x.id && d.switchSec).length}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Card>
  )
}

function Tile({ icon: Icon, label, value, sub }: { icon: typeof Cpu; label: string; value: string; sub: string }): JSX.Element {
  return (
    <Card className="px-5 py-4">
      <div className="flex items-center gap-2 text-[12.5px] text-muted">
        <Icon className="h-4 w-4" /> {label}
      </div>
      <div className="tabular mt-1.5 text-[24px] font-semibold tracking-[-0.02em]">{value}</div>
      <div className="truncate text-[12px] text-muted">{sub}</div>
    </Card>
  )
}

function ChartCard({ icon, title, value, children }: { icon: typeof Cpu; title: string; value: string; children: React.ReactNode }): JSX.Element {
  return (
    <Card>
      <CardHeader icon={icon} title={title} action={<span className="tabular text-[14px] font-semibold">{value}</span>} />
      <div className="px-4 pb-3 pt-3">{children}</div>
    </Card>
  )
}
