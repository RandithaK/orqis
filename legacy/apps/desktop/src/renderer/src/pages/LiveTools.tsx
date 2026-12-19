import { useEffect, useRef, useState } from 'react'
import { Activity, Code2, FolderLock, FolderOpen, FolderPlus, Lock, Package, RotateCcw, ShieldCheck, SquareTerminal, Trash2 } from 'lucide-react'
import { api } from '@/api/client'
import { Badge, Button, Card, CardHeader, Page, PageHeader, Segmented, Toggle } from '@/components/ui'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useTools, type ToolActivity, type ToolPermission } from '@/store/tools'

export function LiveToolsPage(): JSX.Element {
  const info = useTools((s) => s.info)
  const refresh = useTools((s) => s.refresh)
  useEffect(() => void refresh(), [refresh])
  if (!info) return <Page>Loading…</Page>
  return (
    <Page>
      <PageHeader title="Tools & permissions" subtitle="What agents may do on this computer, where, and when they must ask you first." />
      <div className="grid grid-cols-3 gap-5">
        <Permissions />
        <div className="space-y-5">
          <Folders />
          <Safety />
          <Sandbox />
        </div>
        <Terminal />
        <ActivityLog />
      </div>
    </Page>
  )
}

function Permissions(): JSX.Element {
  const groups = useTools((s) => s.info?.groups ?? [])
  const setGroup = useTools((s) => s.setGroup)
  return (
    <Card className="col-span-2">
      <CardHeader icon={ShieldCheck} title="Tool permissions" subtitle="Allow runs without asking · Ask pauses for your approval · Deny hides the tool from agents" />
      <ul className="divide-y divide-line px-5 pb-2 pt-2">
        {groups.map((g) => (
          <li key={g.id} className={cn('flex items-center gap-4 py-3.5', !g.enabled && 'opacity-55')}>
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-[13.5px] font-medium">{g.name}</span>
                {g.sandboxed && <Badge tone="blue">Separate process</Badge>}
                {g.destructive && <Badge tone="red">Can change things</Badge>}
                {g.always_ask && <Badge tone="amber">Always asks</Badge>}
              </div>
              <p className="text-[12.5px] text-muted">{g.description}</p>
              <div className="mt-1 flex flex-wrap gap-1">
                {g.tools.map((t) => (
                  <code key={t} className="rounded bg-surface-2 px-1.5 py-px font-mono text-[11px] text-muted">
                    {t}
                  </code>
                ))}
              </div>
            </div>
            <Segmented<ToolPermission>
              size="sm"
              value={g.permission}
              onChange={(v) => void setGroup(g.id, { permission: v })}
              options={[
                { id: 'allow', label: 'Allow' },
                { id: 'ask', label: 'Ask' },
                { id: 'deny', label: 'Deny' }
              ]}
            />
            <Toggle checked={g.enabled} onChange={(v) => void setGroup(g.id, { enabled: v })} label={`Enable ${g.name}`} />
          </li>
        ))}
      </ul>
    </Card>
  )
}

function Folders(): JSX.Element {
  const roots = useTools((s) => s.info?.roots ?? [])
  const { addRoot, removeRoot } = useTools.getState()
  const toast = useApp((s) => s.toast)
  const pick = async (): Promise<void> => {
    if (!window.orqis?.pickFolder) return toast('Choosing folders needs the desktop app.', 'error')
    const path = await window.orqis.pickFolder()
    if (path) await addRoot(path, 'read')
  }
  return (
    <Card>
      <CardHeader icon={FolderLock} title="Workspace folders" subtitle="Agents can't touch anything outside these" />
      <ul className="space-y-2 px-5 pb-3 pt-3">
        {roots.map((r) => (
          <li key={r.path} className="rounded-xl border border-line px-3 py-2.5">
            <div className="flex items-center gap-2">
              <span className="flex-1 truncate text-[13px] font-medium">{r.label}</span>
              {r.default && <Badge tone="green">default</Badge>}
              {!r.exists && <Badge tone="red">missing</Badge>}
              <button aria-label="Open folder" title="Open folder" onClick={() => void window.orqis?.openPath(r.path)} className="text-faint hover:text-ink">
                <FolderOpen className="h-3.5 w-3.5" />
              </button>
              {!r.builtin && (
                <button aria-label="Disconnect folder" title="Disconnect" onClick={() => void removeRoot(r.path)} className="text-faint hover:text-danger">
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
            <code className="block truncate font-mono text-[11px] text-muted" title={r.path}>
              {r.path}
            </code>
            {r.builtin ? (
              <p className="mt-1 text-[11.5px] text-faint">Orqis's own working folder, used when no other folder is connected.</p>
            ) : (
              <select
                value={r.mode}
                onChange={(e) => void addRoot(r.path, e.target.value as 'read' | 'readwrite')}
                className="mt-1.5 rounded-md border border-line bg-surface px-1.5 py-0.5 text-[12px]"
              >
                <option value="read">Read only</option>
                <option value="readwrite">Read & write</option>
              </select>
            )}
          </li>
        ))}
      </ul>
      <div className="px-5 pb-5">
        <Button size="sm" icon={FolderPlus} onClick={() => void pick()}>
          Connect folder
        </Button>
      </div>
    </Card>
  )
}

function Safety(): JSX.Element {
  const snapshot = useTools((s) => s.info?.snapshot ?? true)
  const setSnapshot = useTools((s) => s.setSnapshot)
  return (
    <Card>
      <CardHeader icon={Lock} title="Safety" />
      <div className="space-y-4 px-5 pb-5 pt-4">
        <div className="flex items-center gap-3">
          <div className="flex-1">
            <div className="text-[13px] font-medium">Snapshot before changes</div>
            <div className="text-[12px] text-muted">Keep a copy of files before agents edit or delete them</div>
          </div>
          <Toggle checked={snapshot} onChange={(v) => void setSnapshot(v)} label="Snapshot before changes" />
        </div>
        <div className="flex items-center gap-3">
          <div className="flex-1">
            <div className="text-[13px] font-medium">Deleting always asks</div>
            <div className="text-[12px] text-muted">Can't be turned off</div>
          </div>
          <Toggle checked disabled onChange={() => undefined} label="Deleting always asks" />
        </div>
        <p className="rounded-xl bg-warn-soft px-3 py-2.5 text-[12px] text-warn">
          Python and terminal commands run as separate processes with time limits, inside a connected folder. That is not a security sandbox: code can
          still reach the network and any file your Windows account can. Use “Ask” if you want to review code first.
        </p>
      </div>
    </Card>
  )
}

function Sandbox(): JSX.Element {
  const sandbox = useTools((s) => s.info?.sandbox)
  const log = useTools((s) => s.sandboxLog)
  const setup = useTools((s) => s.setupSandbox)
  if (!sandbox) return <></>
  return (
    <Card>
      <CardHeader icon={Package} title="Python sandbox" subtitle={sandbox.ready ? 'Ready' : 'Not set up yet'} action={<Badge tone={sandbox.ready ? 'green' : 'amber'}>{sandbox.ready ? 'Ready' : 'Setup needed'}</Badge>} />
      <div className="space-y-3 px-5 pb-5 pt-3">
        <p className="text-[12px] text-muted">
          A separate virtual environment with {sandbox.packages_wanted.join(', ')}. <code className="font-mono text-[11px]">{sandbox.path}</code>
        </p>
        <Button size="sm" icon={Code2} disabled={sandbox.setting_up} onClick={() => void setup()}>
          {sandbox.setting_up ? 'Setting up…' : sandbox.ready ? 'Reinstall packages' : 'Set up Python sandbox'}
        </Button>
        {log.length > 0 && <pre className="max-h-40 overflow-auto rounded-lg bg-surface-2 p-2 font-mono text-[11px] text-muted">{log.slice(-30).join('\n')}</pre>}
      </div>
    </Card>
  )
}

function Terminal(): JSX.Element {
  const allow = useTools((s) => s.info?.shell_allowlist ?? [])
  const [lines, setLines] = useState<{ kind: 'in' | 'out' | 'err'; text: string }[]>([
    { kind: 'out', text: 'Runs in your default workspace folder. Same rules as agents: allowlisted commands only, no pipes or chaining.' }
  ])
  const [cmd, setCmd] = useState('')
  const [busy, setBusy] = useState(false)
  const end = useRef<HTMLDivElement>(null)
  useEffect(() => end.current?.scrollIntoView({ block: 'nearest' }), [lines.length])

  const run = async (c: string): Promise<void> => {
    if (c === 'clear') return setLines([])
    setLines((l) => [...l, { kind: 'in', text: c }])
    setBusy(true)
    try {
      const r = await api<{ status: string; error: string | null; output: { output?: string } | null }>('/api/tools/run', {
        method: 'POST',
        body: JSON.stringify({ name: 'run_command', args: { command: c } })
      })
      const text = r.output?.output?.trimEnd() || r.error || '(no output)'
      setLines((l) => [...l, { kind: r.status === 'ok' ? 'out' : 'err', text }])
    } catch (e) {
      setLines((l) => [...l, { kind: 'err', text: e instanceof Error ? e.message : String(e) }])
    } finally {
      setBusy(false)
    }
  }

  return (
    <Card className="col-span-3 overflow-hidden">
      <CardHeader icon={SquareTerminal} title="Terminal" subtitle={`Allowed: ${allow.join(', ')}`} />
      <div className="mx-5 mb-5 mt-3 h-[220px] overflow-y-auto rounded-xl bg-[#0f1512] p-4 font-mono text-[12.5px] leading-relaxed text-[#d6e2da]">
        {lines.map((l, i) => (
          <div key={i} className={cn('whitespace-pre-wrap', l.kind === 'err' && 'text-[#f0b43c]')}>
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
            if (cmd.trim() && !busy) void run(cmd.trim())
            setCmd('')
          }}
        >
          <span className="text-[#5fd394]">orqis&gt;</span>
          <input value={cmd} onChange={(e) => setCmd(e.target.value)} disabled={busy} className="flex-1 bg-transparent text-[#d6e2da] focus:outline-none" aria-label="Terminal command" spellCheck={false} />
        </form>
        <div ref={end} />
      </div>
    </Card>
  )
}

function ActivityLog(): JSX.Element {
  const activity = useTools((s) => s.activity)
  const restore = useTools((s) => s.restore)
  const tone = (a: ToolActivity): 'green' | 'red' | 'gray' => (a.status === 'ok' ? 'green' : a.status === 'error' ? 'red' : 'gray')
  return (
    <Card className="col-span-3">
      <CardHeader icon={Activity} title="Activity" subtitle="Every tool call since the engine started" />
      {activity.length === 0 ? (
        <p className="px-5 pb-5 pt-3 text-[13px] text-muted">No tool calls yet. Ask something in the Workspace with Tools on, or use the terminal above.</p>
      ) : (
        <ul className="divide-y divide-line px-5 pb-2 pt-2">
          {activity.slice(0, 50).map((a) => (
            <li key={a.id} className="flex items-center gap-3 py-2.5 text-[12.5px]">
              <span className="tabular w-[84px] shrink-0 whitespace-nowrap text-faint">{new Date(a.started_at * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' })}</span>
              <span className="min-w-0 flex-1 truncate" title={a.preview}>
                <span className="font-medium">{a.title}</span>
                {a.error && <span className="text-danger"> · {a.error}</span>}
              </span>
              {a.approval && <span className="text-[11.5px] text-faint">{a.approval === 'auto' ? 'allowed' : a.approval}</span>}
              <span className="tabular w-12 text-right text-faint">{(a.duration_ms / 1000).toFixed(1)}s</span>
              <Badge tone={tone(a)}>{a.status === 'ok' ? 'Done' : a.status === 'error' ? 'Failed' : 'Not allowed'}</Badge>
              {a.snapshot ? (
                <Button size="sm" variant="ghost" icon={RotateCcw} onClick={() => void restore(a.snapshot!)} title="Put back the version from before this change">
                  Restore
                </Button>
              ) : (
                <span className="w-[86px]" />
              )}
            </li>
          ))}
        </ul>
      )}
    </Card>
  )
}
