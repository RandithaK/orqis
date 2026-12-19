import { useEffect, useRef, useState } from 'react'
import { BoxSelect, ChartColumn, FileCog, FolderLock, FolderPlus, Lock, Play, ShieldCheck, SquareTerminal, Trash2 } from 'lucide-react'
import { Badge, Card, CardHeader, Page, PageHeader, Segmented, Toggle } from '@/components/ui'
import type { Permission, Tool } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { LiveToolsPage } from './LiveTools'

const CAT_ICON: Record<Tool['category'], typeof Play> = { Files: FileCog, Execution: Play, Analysis: ChartColumn, Output: BoxSelect }

export function ToolsPage(): JSX.Element {
  const live = useConnection((st) => st.status === 'live')
  return live ? <LiveToolsPage /> : <DemoToolsPage />
}

/** Demo mode: simulated permissions and terminal. */
function DemoToolsPage(): JSX.Element {
  const tools = useApp((s) => s.tools)
  const updateTool = useApp((s) => s.updateTool)
  const projects = useApp((s) => s.projects)
  const [access, setAccess] = useState(() => projects.map((p) => ({ path: p.folder, mode: p.id === 'thesis' ? 'read' : 'readwrite' })))
  const [safety, setSafety] = useState({ approveDestructive: true, networkInSandbox: false, snapshot: true })

  return (
    <Page>
      <PageHeader title="Tools & permissions" subtitle="What agents are allowed to do on your machine, and when they must ask first." />
      <div className="grid grid-cols-3 gap-5">
        <Card className="col-span-2">
          <CardHeader icon={ShieldCheck} title="Tool permissions" subtitle="Allow runs without asking · Ask pauses for approval · Deny blocks the tool" />
          <ul className="divide-y divide-line px-5 pb-2 pt-2">
            {tools.map((t) => {
              const Icon = CAT_ICON[t.category]
              return (
                <li key={t.id} className={cn('flex items-center gap-4 py-3.5', !t.enabled && 'opacity-55')}>
                  <span className="flex h-9 w-9 items-center justify-center rounded-xl bg-surface-2">
                    <Icon className="h-[17px] w-[17px] text-ink/80" />
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="text-[13.5px] font-medium">{t.name}</span>
                      <code className="font-mono text-[11px] text-faint">{t.id}</code>
                      {t.sandboxed && <Badge tone="blue">Sandboxed</Badge>}
                      {t.destructive && <Badge tone="red">Destructive</Badge>}
                    </div>
                    <p className="text-[12.5px] text-muted">{t.description}</p>
                  </div>
                  <Segmented<Permission>
                    size="sm"
                    value={t.permission}
                    onChange={(v) => updateTool(t.id, { permission: v })}
                    options={[
                      { id: 'allow', label: 'Allow' },
                      { id: 'ask', label: 'Ask' },
                      { id: 'deny', label: 'Deny' }
                    ]}
                  />
                  <Toggle checked={t.enabled} onChange={(v) => updateTool(t.id, { enabled: v })} label={`Enable ${t.name}`} />
                </li>
              )
            })}
          </ul>
        </Card>
        <div className="space-y-5">
          <Card>
            <CardHeader icon={FolderLock} title="Workspace access" subtitle="Agents can't touch anything outside these folders" />
            <ul className="space-y-2 px-5 pb-3 pt-3">
              {access.map((a, i) => (
                <li key={a.path} className="rounded-xl border border-line px-3 py-2.5">
                  <div className="flex items-center gap-2">
                    <code className="flex-1 truncate font-mono text-[11.5px]">{a.path}</code>
                    <button aria-label="Remove access" onClick={() => setAccess(access.filter((_, j) => j !== i))} className="text-faint hover:text-danger">
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                  <select
                    value={a.mode}
                    onChange={(e) => setAccess(access.map((x, j) => (j === i ? { ...x, mode: e.target.value } : x)))}
                    className="mt-1.5 rounded-md border border-line bg-surface px-1.5 py-0.5 text-[12px]"
                  >
                    <option value="read">Read only</option>
                    <option value="readwrite">Read & write</option>
                  </select>
                </li>
              ))}
            </ul>
            <div className="px-5 pb-5">
              <label className="inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border border-line px-2.5 text-[12.5px] font-medium hover:bg-surface-2">
                <FolderPlus className="h-4 w-4" /> Add folder
                <input
                  type="file"
                  hidden
                  onChange={(e) => {
                    const f = e.target.files?.[0] as (File & { webkitRelativePath: string }) | undefined
                    if (f) setAccess([...access, { path: f.webkitRelativePath.split('/')[0], mode: 'read' }])
                  }}
                  {...({ webkitdirectory: '' } as Record<string, string>)}
                />
              </label>
            </div>
          </Card>
          <Card>
            <CardHeader icon={Lock} title="Safety" />
            <div className="space-y-4 px-5 pb-5 pt-4">
              {(
                [
                  ['approveDestructive', 'Approve destructive operations', 'Deleting, overwriting or running shell commands always asks first'],
                  ['networkInSandbox', 'Network access in sandbox', 'Let Python scripts reach the internet'],
                  ['snapshot', 'Snapshot before writes', 'Keep a copy of files before agents change them']
                ] as const
              ).map(([k, title, hint]) => (
                <div key={k} className="flex items-center gap-3">
                  <div className="flex-1">
                    <div className="text-[13px] font-medium">{title}</div>
                    <div className="text-[12px] text-muted">{hint}</div>
                  </div>
                  <Toggle checked={safety[k]} disabled={k === 'approveDestructive'} onChange={(v) => setSafety({ ...safety, [k]: v })} label={title} />
                </div>
              ))}
            </div>
          </Card>
        </div>
        <Terminal />
      </div>
    </Page>
  )
}

const OUTPUT: Record<string, string> = {
  help: 'Available in preview: dir, python --version, nvidia-smi, pip list, clear',
  dir: ' data\\\n outputs\\\n notes.md\n 3 items',
  ls: ' data/\n outputs/\n notes.md',
  'python --version': 'Python 3.11.9 (sandbox: .orqis/venv)',
  'pip list': 'pandas       2.2.3\nmatplotlib   3.9.2\nnumpy        2.1.3\nreportlab    4.2.5',
  'nvidia-smi': 'GPU 0  8188MiB total | 7102MiB used | 82% util | 71C'
}

function Terminal(): JSX.Element {
  const [lines, setLines] = useState<{ kind: 'in' | 'out' | 'warn'; text: string }[]>([
    { kind: 'out', text: 'Orqis sandboxed terminal · C:\\Users\\me\\Documents\\Sales' },
    { kind: 'out', text: 'Type "help" to see what works in this preview.' }
  ])
  const [cmd, setCmd] = useState('')
  const end = useRef<HTMLDivElement>(null)
  useEffect(() => end.current?.scrollIntoView({ block: 'nearest' }), [lines.length])

  const runCmd = (c: string): void => {
    if (c === 'clear') return setLines([])
    const out = OUTPUT[c]
    const destructive = /^(rm|del|rmdir|format|rd)\b/.test(c)
    setLines((l) => [
      ...l,
      { kind: 'in', text: c },
      out
        ? { kind: 'out', text: out }
        : destructive
          ? { kind: 'warn', text: `Blocked: "${c.split(' ')[0]}" is destructive and needs approval. Ask an agent to do it so the request shows up for review.` }
          : { kind: 'warn', text: `'${c}' isn't available in the UI preview.` }
    ])
  }

  return (
    <Card className="col-span-3 overflow-hidden">
      <CardHeader icon={SquareTerminal} title="Terminal" subtitle="Commands run inside the project folder, in the sandbox" />
      <div className="mx-5 mb-5 mt-3 h-[220px] overflow-y-auto rounded-xl bg-[#0f1512] p-4 font-mono text-[12.5px] leading-relaxed text-[#d6e2da]">
        {lines.map((l, i) => (
          <div key={i} className={cn('whitespace-pre-wrap', l.kind === 'warn' && 'text-[#f0b43c]')}>
            {l.kind === 'in' ? (
              <>
                <span className="text-[#5fd394]">orqis&gt;</span> {l.text}
              </>
            ) : (
              l.text
            )}
          </div>
        ))}
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (cmd.trim()) runCmd(cmd.trim())
            setCmd('')
          }}
        >
          <span className="text-[#5fd394]">orqis&gt;</span>
          <input value={cmd} onChange={(e) => setCmd(e.target.value)} className="flex-1 bg-transparent text-[#d6e2da] focus:outline-none" aria-label="Terminal command" spellCheck={false} />
        </form>
        <div ref={end} />
      </div>
    </Card>
  )
}
