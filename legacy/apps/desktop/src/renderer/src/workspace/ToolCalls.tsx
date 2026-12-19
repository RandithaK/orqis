import { useState } from 'react'
import { ChevronDown, ChevronRight, Code2, ImageIcon, ExternalLink, FilePen, FileText, FolderOpen, FolderSearch, Hand, Loader2, SquareTerminal, Table2, Trash2, Wrench, type LucideIcon } from 'lucide-react'
import { BACKEND_URL } from '@/api/client'
import { Badge } from '@/components/ui'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import type { ToolCallInfo } from '@/store/chat'
import { filePreviewUrl, useTools } from '@/store/tools'

const ICONS: Record<string, LucideIcon> = {
  list_directory: FolderSearch,
  search_files: FolderSearch,
  read_file: FileText,
  write_file: FilePen,
  edit_file: FilePen,
  delete_file: Trash2,
  run_python: Code2,
  run_command: SquareTerminal,
  inspect_table: Table2,
  generate_image: ImageIcon
}

const IMAGE = /\.(png|jpe?g|gif|webp|svg)$/i

export function ToolCalls({ calls, messageId }: { calls: ToolCallInfo[]; messageId: string }): JSX.Element {
  return (
    <div className="mt-2 space-y-1.5">
      {calls.map((c) => (
        <ToolCallCard key={c.id} call={c} messageId={messageId} />
      ))}
    </div>
  )
}

function ToolCallCard({ call, messageId }: { call: ToolCallInfo; messageId: string }): JSX.Element {
  const [open, setOpen] = useState(false)
  const waiting = useTools((s) => s.approvals.some((a) => (a.context.message_id === messageId || a.context.step_id === messageId) && a.tool === call.name)) && call.status === 'running'
  const toast = useApp((s) => s.toast)
  const Icon = ICONS[call.name] ?? Wrench
  const code = typeof call.args.code === 'string' ? call.args.code : typeof call.args.command === 'string' ? call.args.command : null
  const content = typeof call.args.content === 'string' ? call.args.content : null

  const status = waiting
    ? { label: 'Waiting for your approval', tone: 'amber' as const, icon: Hand }
    : call.status === 'running'
      ? { label: 'Running', tone: 'blue' as const, icon: undefined }
      : call.status === 'ok'
        ? { label: 'Done', tone: 'green' as const, icon: undefined }
        : call.status === 'denied'
          ? { label: 'Not allowed', tone: 'gray' as const, icon: undefined }
          : { label: 'Failed', tone: 'red' as const, icon: undefined }

  const openFile = async (p: string): Promise<void> => {
    const err = await window.orqis?.openPath(p)
    if (err) toast(err, 'error')
  }

  return (
    <div className={cn('rounded-xl border bg-surface-2/50', waiting ? 'border-warn/50' : 'border-line')}>
      <button onClick={() => setOpen(!open)} className="flex w-full items-center gap-2.5 px-3 py-2 text-left" aria-expanded={open}>
        {open ? <ChevronDown className="h-3.5 w-3.5 shrink-0 text-faint" /> : <ChevronRight className="h-3.5 w-3.5 shrink-0 text-faint" />}
        {call.status === 'running' && !waiting ? <Loader2 className="h-4 w-4 shrink-0 animate-spin text-info" /> : <Icon className="h-4 w-4 shrink-0 text-muted" />}
        <span className="min-w-0 flex-1 truncate text-[12.5px] font-medium">{call.title}</span>
        {call.duration_ms != null && call.status !== 'running' && <span className="tabular text-[11px] text-faint">{(call.duration_ms / 1000).toFixed(1)}s</span>}
        <Badge tone={status.tone} icon={status.icon} className="py-0.5 text-[11px]">
          {status.label}
        </Badge>
      </button>
      {call.error && call.status !== 'running' && <p className="px-3 pb-2 pl-[38px] text-[12px] text-danger">{call.error}</p>}
      {open && (
        <div className="space-y-2 border-t border-line px-3 py-2.5">
          {code && <pre className="max-h-64 overflow-auto rounded-lg bg-[#0f1512] p-2.5 font-mono text-[11.5px] leading-relaxed text-[#d6e2da]">{code}</pre>}
          {content && <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded-lg border border-line bg-surface p-2.5 font-mono text-[11.5px]">{content}</pre>}
          {!code && !content && <pre className="overflow-auto font-mono text-[11.5px] text-muted">{JSON.stringify(call.args, null, 2)}</pre>}
          {call.preview && (
            <div>
              <div className="mb-1 text-[11px] font-medium uppercase tracking-wider text-faint">Output</div>
              <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded-lg border border-line bg-surface p-2.5 font-mono text-[11.5px]">{call.preview}</pre>
            </div>
          )}
          {call.snapshot && <p className="text-[11.5px] text-muted">The previous version was saved; restore it from Tools → Activity.</p>}
        </div>
      )}
      {!!call.files_abs?.length && (
        <div className="flex flex-wrap gap-2 px-3 pb-2.5 pl-[38px]">
          {call.files_abs.map((p, i) => (
            <div key={p} className="overflow-hidden rounded-lg border border-line bg-surface">
              {IMAGE.test(p) && <img src={filePreviewUrl(p, BACKEND_URL)} alt={call.files?.[i] ?? p} className="max-h-56 max-w-[420px] bg-white object-contain" />}
              <div className="flex items-center gap-1 px-2 py-1 text-[12px]">
                <span className="max-w-[240px] truncate font-mono text-[11.5px]">{call.files?.[i] ?? p}</span>
                <button onClick={() => void openFile(p)} className="rounded p-1 text-muted hover:bg-surface-2 hover:text-ink" title="Open" aria-label="Open file">
                  <ExternalLink className="h-3.5 w-3.5" />
                </button>
                <button onClick={() => window.orqis?.showInFolder(p)} className="rounded p-1 text-muted hover:bg-surface-2 hover:text-ink" title="Show in folder" aria-label="Show in folder">
                  <FolderOpen className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  )
}
