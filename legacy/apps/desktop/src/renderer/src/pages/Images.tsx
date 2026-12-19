import { useEffect, useMemo, useState } from 'react'
import {
  CheckCircle2,
  Copy,
  Dices,
  Download,
  ExternalLink,
  FolderOpen,
  ImageIcon,
  Loader2,
  PlugZap,
  RotateCcw,
  Sparkles,
  Square,
  Trash2,
  Wand2,
  X
} from 'lucide-react'
import { BACKEND_URL } from '@/api/client'
import { Badge, Button, Card, CardHeader, Empty, Field, Page, PageHeader, Progress, Segmented, inputCls } from '@/components/ui'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { SIZES, sizeFor, useImages, type GalleryImage, type ImageModel, type SizeId } from '@/store/images'
import { useProjects } from '@/store/projects'
import { filePreviewUrl } from '@/store/tools'

const GB = 1024 ** 3


export function ImagesPage(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  const status = useImages((s) => s.status)
  const activeProject = useProjects((s) => s.projects.find((p) => p.id === s.activeId))
  const activeId = useProjects((s) => s.activeId)
  const { refresh, refreshGallery } = useImages.getState()
  useEffect(() => {
    if (live) void refresh()
  }, [live, refresh])
  useEffect(() => {
    if (live) void refreshGallery()
  }, [live, activeId, refreshGallery])

  return (
    <Page>
      <PageHeader
        title="Images"
        subtitle="Create pictures from a description on this computer. Nothing is sent anywhere."
        actions={
          <div className="flex items-center gap-2">
            {activeProject && <Badge tone="blue" icon={FolderOpen}>{activeProject.name}</Badge>}
            {status?.device && <Badge tone="gray">{status.device}</Badge>}
          </div>
        }
      />
      {!live ? (
        <Card className="flex items-start gap-3 p-5 text-[13px] text-muted">
          <PlugZap className="mt-0.5 h-4 w-4 shrink-0" />
          Image generation runs in the Orqis engine, which isn't connected. Start it to set up and create images.
        </Card>
      ) : !status ? (
        <Card className="p-8 text-center text-[13px] text-muted">Loading…</Card>
      ) : status.ready ? (
        <Studio />
      ) : (
        <Setup />
      )}
    </Page>
  )
}

/* ---------------------------------------------------------------- setup --------------------------------------------------------------- */

function Setup(): JSX.Element {
  const status = useImages((s) => s.status!)
  const log = useImages((s) => s.setupLog)
  const { setup, download } = useImages.getState()
  const rt = status.runtime
  const first = status.models[0]
  const anyInstalled = status.models.some((m) => m.installed)
  const downloading = status.models.some((m) => m.download)
  const busy = rt.setting_up || downloading

  const startAll = (): void => {
    if (!rt.ready && !rt.setting_up) void setup()
    if (first && !first.installed && !first.download) void download(first.id)
  }

  return (
    <div className="mx-auto max-w-[860px] space-y-5">
      <Card className="p-6">
        <div className="flex items-start gap-4">
          <span className="flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-brand-soft text-brand-ink">
            <Wand2 className="h-6 w-6" />
          </span>
          <div className="min-w-0 flex-1">
            <h2 className="text-[17px] font-semibold">Set up image generation</h2>
            <p className="mt-1 text-[13px] text-muted">
              One click installs the image runtime (ONNX Runtime with DirectML, about 100 MB, Microsoft-signed so Windows allows it) and downloads{' '}
              {first ? `${first.name} (${first.size_gb.toFixed(1)} GB)` : 'a model'}. After that, chat, agents and this page can all create images, offline.
            </p>
            <Button className="mt-4" variant="primary" icon={busy ? Loader2 : Download} disabled={busy || (rt.ready && anyInstalled)} onClick={startAll}>
              {busy ? 'Setting up…' : 'Set up image generation'}
            </Button>
          </div>
        </div>
        <ol className="mt-6 space-y-3 border-t border-line pt-5">
          <SetupStep
            n={1}
            done={rt.ready}
            busy={rt.setting_up}
            title="Image runtime"
            detail={rt.ready ? 'Installed' : rt.error ? rt.error : rt.setting_up ? 'Installing…' : `${rt.packages.join(', ')}`}
            error={!!rt.error && !rt.setting_up}
            action={!rt.ready && !rt.setting_up ? <Button size="sm" onClick={() => void setup()}>{rt.error ? 'Try again' : 'Install'}</Button> : undefined}
          />
          <SetupStep
            n={2}
            done={anyInstalled}
            busy={downloading}
            title="An image model"
            detail={anyInstalled ? 'Downloaded' : downloading ? 'Downloading…' : 'Choose one below'}
          />
        </ol>
        {log.length > 0 && <pre className="mt-4 max-h-44 overflow-auto rounded-lg bg-surface-2 p-2 font-mono text-[11px] text-muted">{log.slice(-40).join('\n')}</pre>}
      </Card>
      <ModelsCard />
    </div>
  )
}

function SetupStep({ n, done, busy, title, detail, error, action }: { n: number; done: boolean; busy: boolean; title: string; detail: string; error?: boolean; action?: React.ReactNode }): JSX.Element {
  return (
    <li className="flex items-center gap-3">
      <span
        className={cn(
          'flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[12px] font-semibold',
          done ? 'bg-brand text-on-brand' : error ? 'bg-danger-soft text-danger' : 'bg-surface-2 text-muted'
        )}
      >
        {done ? <CheckCircle2 className="h-4 w-4" /> : busy ? <Loader2 className="h-4 w-4 animate-spin" /> : n}
      </span>
      <div className="min-w-0 flex-1">
        <div className="text-[13.5px] font-medium">{title}</div>
        <div className={cn('truncate text-[12.5px]', error ? 'text-danger' : 'text-muted')} title={detail}>
          {detail}
        </div>
      </div>
      {action}
    </li>
  )
}

function ModelsCard(): JSX.Element {
  const models = useImages((s) => s.status?.models ?? [])
  const active = useImages((s) => s.status?.active)
  return (
    <Card>
      <CardHeader icon={ImageIcon} title="Image models" subtitle="Stable Diffusion-style models in ONNX format, stored in models/images" />
      <ul className="divide-y divide-line px-5 pb-2">
        {models.map((m) => (
          <ModelRow key={m.id} model={m} busy={active?.model === m.id} />
        ))}
      </ul>
    </Card>
  )
}

function ModelRow({ model: m, busy }: { model: ImageModel; busy: boolean }): JSX.Element {
  const { download, cancelDownload, remove } = useImages.getState()
  const d = m.download
  return (
    <li className="flex items-center gap-4 py-3.5">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-[13.5px] font-medium">{m.name}</span>
          <span className="text-[12px] text-faint">{m.publisher}</span>
          {m.installed && !m.optimizing && <Badge tone="green">Downloaded</Badge>}
          {m.optimizing && (
            <Badge tone="amber" icon={Loader2}>
              Optimizing for your GPU…
            </Badge>
          )}
        </div>
        <p className="text-[12.5px] text-muted">{m.description}</p>
        {(m.tags.length > 0 || m.content_note) && (
          <div className="mt-1 flex flex-wrap items-center gap-1">
            {m.tags.map((t) => (
              <Badge key={t} tone="gray">
                {t}
              </Badge>
            ))}
            {m.content_note && <span className="text-[11.5px] text-warn">{m.content_note}</span>}
          </div>
        )}
        <p className="mt-0.5 text-[11.5px] text-faint">
          {m.size_gb.toFixed(1)} GB · {m.width}×{m.height} · up to ~{m.vram_gb.toFixed(1)} GB of GPU memory while generating ·{' '}
          <a className="underline-offset-2 hover:underline" title={m.license} href={m.license_url} target="_blank" rel="noreferrer">
            licence
          </a>
        </p>
      </div>
      {d ? (
        <div className="w-[220px]">
          <div className="tabular mb-1 flex justify-between text-[11.5px] text-muted">
            <span>
              {(d.received / GB).toFixed(2)} / {(d.total / GB).toFixed(2)} GB
            </span>
            <span>{(d.bytes_per_s / 1024 ** 2).toFixed(1)} MB/s</span>
          </div>
          <div className="flex items-center gap-2">
            <Progress value={d.total ? (d.received / d.total) * 100 : 0} className="flex-1" />
            <button onClick={() => void cancelDownload(m.id)} aria-label="Cancel download" className="rounded p-0.5 text-muted hover:text-danger">
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      ) : m.installed ? (
        <Button size="sm" variant="ghost" icon={Trash2} disabled={busy} onClick={() => void remove(m.id)}>
          Delete
        </Button>
      ) : (
        <Button size="sm" icon={Download} onClick={() => void download(m.id)}>
          Download
        </Button>
      )}
    </li>
  )
}

/* ---------------------------------------------------------------- studio -------------------------------------------------------------- */

function Studio(): JSX.Element {
  const status = useImages((s) => s.status!)
  const gallery = useImages((s) => s.gallery)
  const installed = useMemo(() => status.models.filter((m) => m.installed), [status.models])
  const [modelId, setModelId] = useState(status.default_model ?? installed[0]?.id ?? '')
  const model = installed.find((m) => m.id === modelId) ?? installed[0]
  const [prompt, setPrompt] = useState('')
  const [negative, setNegative] = useState('')
  const [size, setSize] = useState<SizeId>('square')
  const [steps, setSteps] = useState(model?.steps ?? 1)
  const [seed, setSeed] = useState<string>('')
  const [count, setCount] = useState<'1' | '2' | '4'>('1')
  const active = status.active
  const { generate, cancel } = useImages.getState()
  const toast = useApp((s) => s.toast)

  // Each model has its own sweet spot (1 for SD-Turbo, 4 for Hyper models, ~25 for SDXL).
  useEffect(() => {
    if (model) setSteps(model.steps)
  }, [model?.id]) // eslint-disable-line react-hooks/exhaustive-deps

  const dims = sizeFor(size, model)
  const usesGuidance = (model?.guidance ?? 0) > 1

  const submit = async (): Promise<void> => {
    if (!prompt.trim() || !model) return
    const s = seed.trim() === '' ? null : Number(seed)
    if (s !== null && (!Number.isInteger(s) || s < 0)) return toast('The seed must be a whole number', 'error')
    await generate({ prompt: prompt.trim(), model: model.id, negative_prompt: usesGuidance ? negative : '', width: dims.w, height: dims.h, steps, seed: s, count: Number(count) })
  }

  const reuse = (img: GalleryImage): void => {
    setPrompt(img.prompt)
    setNegative(img.negative_prompt ?? '')
    setSeed(String(img.seed))
    setSteps(img.steps)
    const match = SIZES.find((s) => (s.sd[0] === img.width && s.sd[1] === img.height) || (s.xl[0] === img.width && s.xl[1] === img.height))
    if (match) setSize(match.id)
    if (installed.some((m) => m.id === img.model)) setModelId(img.model)
  }

  const pct = active ? ((active.index + (active.steps ? active.step / active.steps : 0)) / Math.max(1, active.count)) * 100 : 0

  return (
    <div className="grid grid-cols-[360px_1fr] gap-5 xl:grid-cols-[400px_1fr]">
      <div className="space-y-5">
        <Card className="p-5">
          <form
            className="space-y-4"
            onSubmit={(e) => {
              e.preventDefault()
              void submit()
            }}
          >
            <Field label="Describe the image">
              <textarea
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
                    e.preventDefault()
                    void submit()
                  }
                }}
                rows={4}
                maxLength={1000}
                placeholder="e.g. a cozy cabin in snowy mountains at sunset, watercolor"
                className={cn(inputCls, 'resize-none leading-relaxed')}
              />
            </Field>
            {usesGuidance && (
              <Field label="Avoid (optional)">
                <input value={negative} onChange={(e) => setNegative(e.target.value)} maxLength={1000} placeholder="blurry, text, watermark" className={inputCls} />
              </Field>
            )}
            <Field label="Size">
              <Segmented<SizeId> size="sm" value={size} onChange={setSize} options={SIZES.map((s) => ({ id: s.id, label: s.label }))} />
              <p className="mt-1 text-[11.5px] text-faint">
                {dims.w}×{dims.h}
                {model && (dims.w !== model.width || dims.h !== model.height) ? ` · ${model.name} is trained on ${model.width}×${model.height}; other sizes can repeat or stretch subjects` : ''}
              </p>
            </Field>
            <div className="grid grid-cols-2 gap-4">
              <Field label={`Steps — ${steps}`}>
                <input type="range" min={1} max={model?.max_steps ?? 4} value={steps} onChange={(e) => setSteps(+e.target.value)} className="w-full" />
              </Field>
              <Field label="Images">
                <Segmented<'1' | '2' | '4'> size="sm" value={count} onChange={setCount} options={[{ id: '1', label: '1' }, { id: '2', label: '2' }, { id: '4', label: '4' }]} />
              </Field>
            </div>
            <Field label="Seed" hint="Leave empty for a new picture each time. The same seed and prompt give the same image.">
              <div className="flex gap-2">
                <input value={seed} onChange={(e) => setSeed(e.target.value.replace(/[^\d]/g, ''))} placeholder="Random" className={cn(inputCls, 'font-mono')} />
                <Button type="button" iconOnly aria-label="Random seed" title="Random seed" onClick={() => setSeed(String(Math.floor(Math.random() * 2 ** 31)))}>
                  <Dices className="h-4 w-4" />
                </Button>
              </div>
            </Field>
            {installed.length > 1 && (
              <Field label="Model">
                <select value={model?.id} onChange={(e) => setModelId(e.target.value)} className={inputCls}>
                  {installed.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.name}
                    </option>
                  ))}
                </select>
              </Field>
            )}
            {active ? (
              <div className="space-y-2">
                <div className="flex items-center justify-between text-[12.5px] text-muted">
                  <span>
                    {active.phase === 'optimizing'
                      ? 'Optimizing the model for your GPU (once, about 30 s)…'
                      : active.phase === 'loading'
                      ? 'Loading the model…'
                      : active.owner !== 'page'
                        ? 'An agent is creating an image…'
                        : `Image ${active.index + 1} of ${active.count} · step ${active.step} of ${active.steps}`}
                  </span>
                  <button type="button" onClick={() => void cancel()} className="inline-flex items-center gap-1 font-medium text-danger hover:underline">
                    <Square className="h-3 w-3 fill-current" /> Cancel
                  </button>
                </div>
                <Progress value={active.phase === 'loading' || active.phase === 'optimizing' ? 5 : pct} />
              </div>
            ) : (
              <Button type="submit" variant="primary" icon={Sparkles} disabled={!prompt.trim()} className="w-full justify-center">
                Generate
              </Button>
            )}
            <p className="text-center text-[11.5px] text-faint">Ctrl+Enter to generate</p>
          </form>
        </Card>
        <ModelsCard />
      </div>
      <Gallery images={gallery} onReuse={reuse} />
    </div>
  )
}

function Gallery({ images, onReuse }: { images: GalleryImage[]; onReuse: (img: GalleryImage) => void }): JSX.Element {
  const toast = useApp((s) => s.toast)
  const project = useProjects((s) => s.projects.find((p) => p.id === s.activeId))
  if (!images.length)
    return (
      <Card className="flex items-center justify-center">
        <Empty icon={ImageIcon} title="No images yet" hint={project ? `Images for “${project.name}” are saved in its images folder.` : 'Describe a picture on the left and press Generate.'} />
      </Card>
    )
  return (
    <div className="grid content-start gap-4 [grid-template-columns:repeat(auto-fill,minmax(220px,1fr))]">
      {images.map((img) => (
        <figure key={img.id} className="group overflow-hidden rounded-2xl border border-line bg-surface shadow-card">
          <button className="block w-full bg-surface-2" onClick={() => void window.orqis?.openPath(img.path)} title="Open">
            <img src={filePreviewUrl(img.path, BACKEND_URL)} alt={img.prompt} loading="lazy" className="aspect-square w-full object-contain" />
          </button>
          <figcaption className="space-y-1.5 p-3">
            <p className="line-clamp-2 text-[12.5px]" title={img.prompt}>
              {img.prompt}
            </p>
            <div className="flex items-center gap-1 text-[11.5px] text-faint">
              <span className="flex-1 truncate">
                {img.width}×{img.height} · {img.steps} step{img.steps === 1 ? '' : 's'} · seed {img.seed}
                {img.generate_s != null ? ` · ${img.generate_s.toFixed(1)}s` : ''}
              </span>
              <IconAction label="Use again" icon={RotateCcw} onClick={() => onReuse(img)} />
              <IconAction
                label="Copy seed"
                icon={Copy}
                onClick={() => {
                  void navigator.clipboard.writeText(String(img.seed))
                  toast('Seed copied')
                }}
              />
              <IconAction label="Show in folder" icon={ExternalLink} onClick={() => window.orqis?.showInFolder(img.path)} />
              <IconAction
                label="Delete"
                icon={Trash2}
                danger
                onClick={() => {
                  if (window.confirm('Delete this image? The file is removed from your computer.')) void useImages.getState().deleteImage(img.id)
                }}
              />
            </div>
            {img.source !== 'page' && <Badge tone="blue">by an agent</Badge>}
          </figcaption>
        </figure>
      ))}
    </div>
  )
}

function IconAction({ label, icon: Icon, onClick, danger }: { label: string; icon: typeof Copy; onClick: () => void; danger?: boolean }): JSX.Element {
  return (
    <button onClick={onClick} aria-label={label} title={label} className={cn('rounded-md p-1 text-muted hover:bg-surface-2', danger ? 'hover:text-danger' : 'hover:text-ink')}>
      <Icon className="h-3.5 w-3.5" />
    </button>
  )
}
