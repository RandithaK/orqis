import { useState } from 'react'
import { ChartColumn, Eye, FileText, FileType, FolderOpen, Paperclip } from 'lucide-react'
import { BACKEND_URL } from '@/api/client'
import { filePreviewUrl } from '@/store/tools'
import { BarChart } from '@/components/charts'
import { Modal } from '@/components/ui'
import { MONTHLY_SALES } from '@/data/mock'
import type { Artifact } from '@/data/types'
import { cn } from '@/lib/util'

const KIND = {
  chart: { icon: ChartColumn, label: 'Chart', tint: 'bg-brand-soft text-brand-ink' },
  pdf: { icon: FileText, label: 'PDF', tint: 'bg-danger-soft text-danger' },
  csv: { icon: FileType, label: 'CSV', tint: 'bg-info-soft text-info' },
  md: { icon: FileText, label: 'Markdown', tint: 'bg-surface-2 text-ink' }
} as const

export function ArtifactsCard({ artifacts, pending }: { artifacts: Artifact[]; pending: number }): JSX.Element {
  const [open, setOpen] = useState<Artifact | null>(null)
  return (
    <div className="mt-4 rounded-2xl border border-line bg-surface p-4">
      <div className="mb-3 flex items-center gap-2.5">
        <Paperclip className="h-[17px] w-[17px]" strokeWidth={1.8} />
        <h3 className="text-[14.5px] font-semibold">Artifacts ({artifacts.length})</h3>
        {pending > 0 && <span className="text-[12px] text-muted">· {pending} more expected</span>}
      </div>
      {artifacts.length === 0 ? (
        <p className="rounded-xl border border-dashed border-line px-4 py-5 text-center text-[12.5px] text-muted">Generated files will appear here as agents finish their steps.</p>
      ) : (
        <div className="grid grid-cols-1 gap-3 xl:grid-cols-2">
          {artifacts.map((a) => {
            const k = KIND[a.kind]
            return (
              <div key={a.id} className="flex animate-fade-in items-center gap-3 rounded-xl border border-line px-3 py-2.5">
                <span className={cn('flex h-11 w-11 items-center justify-center rounded-xl', k.tint)}>
                  <k.icon className="h-5 w-5" strokeWidth={1.8} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[13.5px] font-medium" title={a.path ?? a.name}>
                    {a.name}
                  </div>
                  <div className="text-[12.5px] text-muted">
                    {k.label}
                    {a.size ? ` · ${a.size}` : ''}
                  </div>
                </div>
                {a.path && (
                  <button onClick={() => window.orqis?.showInFolder(a.path!)} className="rounded-lg p-2 text-muted hover:bg-surface-2 hover:text-ink" aria-label={`Show ${a.name} in folder`} title="Show in folder">
                    <FolderOpen className="h-[18px] w-[18px]" />
                  </button>
                )}
                <button
                  onClick={() => (a.path && a.kind !== 'chart' ? void window.orqis?.openPath(a.path) : setOpen(a))}
                  className="rounded-lg p-2 text-muted hover:bg-surface-2 hover:text-ink"
                  aria-label={`Open ${a.name}`}
                  title={a.path && a.kind !== 'chart' ? 'Open with its default app' : 'Preview'}
                >
                  <Eye className="h-[18px] w-[18px]" />
                </button>
              </div>
            )
          })}
        </div>
      )}
      <Modal open={!!open} onClose={() => setOpen(null)} title={open?.name ?? ''} width={720}>
        {open && <ArtifactPreview artifact={open} />}
      </Modal>
    </div>
  )
}

const salesData = MONTHLY_SALES.map((d) => ({ label: d.m, value: d.v }))

function ArtifactPreview({ artifact }: { artifact: Artifact }): JSX.Element {
  if (artifact.path)
    return (
      <div className="flex justify-center bg-white p-4">
        <img src={filePreviewUrl(artifact.path, BACKEND_URL)} alt={artifact.name} className="max-h-[70vh] max-w-full object-contain" />
      </div>
    )
  if (artifact.kind === 'chart')
    return (
      <div className="p-6">
        <div className="text-[15px] font-semibold">Monthly revenue, April–November</div>
        <div className="mb-4 text-[12.5px] text-muted">£ thousands · all regions</div>
        <BarChart data={salesData} unit="k" label="Monthly revenue in thousands of pounds" height={260} />
      </div>
    )
  if (artifact.kind === 'pdf')
    return (
      <div className="bg-surface-2 p-6">
        <div className="mx-auto max-w-[520px] rounded-md bg-white p-8 text-[#1b1f1d] shadow-pop">
          <div className="text-[11px] uppercase tracking-widest text-[#1e7d4f]">Sales Report · FY2026 H1</div>
          <h2 className="mt-1 text-[22px] font-semibold">Sales grew 12.4% year-on-year</h2>
          <p className="mt-3 text-[12.5px] leading-relaxed text-[#4a524e]">
            Revenue reached £1.89M between April and November. Online is the fastest-growing channel at +31.0% and now accounts for nearly a quarter of sales. The
            South region declined 4.2%, driven by fewer repeat orders.
          </p>
          <div className="mt-5 grid grid-cols-3 gap-3 text-center">
            {[
              ['£1.89M', 'Revenue'],
              ['+12.4%', 'YoY growth'],
              ['£298k', 'Best month']
            ].map(([v, l]) => (
              <div key={l} className="rounded-md bg-[#f1f5f2] py-3">
                <div className="text-[17px] font-semibold">{v}</div>
                <div className="text-[11px] text-[#68726c]">{l}</div>
              </div>
            ))}
          </div>
          <div className="mt-5 text-[12px] font-medium">Figure 1 — Monthly revenue (£k)</div>
          <div className="mt-1 flex h-28 items-end gap-2 border-b border-[#d6dcd8]">
            {salesData.map((d) => (
              <div key={d.label} className="flex-1 rounded-t-[3px] bg-[#1e7d4f]" style={{ height: `${(d.value / 300) * 100}%` }} title={`${d.label}: £${d.value}k`} />
            ))}
          </div>
          <div className="mt-1 flex gap-2 text-center text-[10px] text-[#68726c]">
            {salesData.map((d) => (
              <span key={d.label} className="flex-1">
                {d.label}
              </span>
            ))}
          </div>
          <p className="mt-5 text-[10.5px] text-[#8a938e]">Page 1 of 6 · Generated locally by Orqis Studio</p>
        </div>
      </div>
    )
  return (
    <div className="p-6 font-mono text-[12.5px] leading-relaxed text-ink">
      <p># Summary</p>
      <p className="mt-2 text-muted">This document was generated by the Writing Agent and reviewed by the Reviewer Agent.</p>
    </div>
  )
}
