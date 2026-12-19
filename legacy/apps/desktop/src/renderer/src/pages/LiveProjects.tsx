import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  Brain,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  File,
  FileText,
  Folder,
  FolderOpen,
  FolderPlus,
  Layers,
  Link2,
  MessageSquare,
  MessageSquarePlus,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Trash2
} from 'lucide-react'
import { api } from '@/api/client'
import { Badge, Button, Card, Empty, Field, Modal, Page, PageHeader, Segmented, Tabs, inputCls } from '@/components/ui'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useChat, type ConversationSummary } from '@/store/chat'
import { openTask } from '@/store/liveRuns'
import { projectArtifacts, projectFiles, useProjects, type LiveProject, type ProjectArtifact, type ProjectFileNode } from '@/store/projects'
import { useRun } from '@/store/run'

const fmtSize = (n: number | null | undefined): string =>
  n == null ? '' : n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1024 ** 2).toFixed(1)} MB`

const fmtAgo = (ts: number): string => {
  const s = Date.now() / 1000 - ts
  if (s < 60) return 'just now'
  if (s < 3600) return `${Math.floor(s / 60)} min ago`
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`
  return new Date(ts * 1000).toLocaleDateString()
}

export function LiveProjectsPage(): JSX.Element {
  const projects = useProjects((s) => s.projects)
  const loaded = useProjects((s) => s.loaded)
  const selectedId = useProjects((s) => s.selectedId)
  const activeId = useProjects((s) => s.activeId)
  const { select, refresh } = useProjects.getState()
  const [creating, setCreating] = useState(false)
  useEffect(() => void refresh(), [refresh])
  const project = projects.find((p) => p.id === selectedId) ?? projects.find((p) => p.id === activeId) ?? projects[0]

  return (
    <Page>
      <PageHeader
        title="Projects"
        subtitle="A project connects a folder and gives every chat and agent in it the same instructions and memory."
        actions={
          <Button variant="primary" icon={Plus} onClick={() => setCreating(true)}>
            New project
          </Button>
        }
      />
      {loaded && projects.length === 0 ? (
        <Card>
          <Empty
            icon={FolderOpen}
            title="No projects yet"
            hint="Create one to keep a folder, instructions and remembered facts together for related chats and tasks."
            action={
              <Button variant="primary" icon={Plus} onClick={() => setCreating(true)}>
                New project
              </Button>
            }
          />
        </Card>
      ) : (
        <div className="grid grid-cols-[300px_1fr] gap-5">
          <div className="space-y-2">
            {projects.map((p) => (
              <button
                key={p.id}
                onClick={() => select(p.id)}
                className={cn(
                  'w-full rounded-2xl border p-4 text-left transition-colors',
                  p.id === project?.id ? 'border-brand/40 bg-brand-soft/60' : 'border-line bg-surface hover:bg-surface-2'
                )}
              >
                <div className="flex items-center gap-2.5">
                  <FolderOpen className={cn('h-[18px] w-[18px]', p.id === project?.id ? 'text-brand-ink' : 'text-muted')} />
                  <span className="flex-1 truncate text-[14px] font-semibold">{p.name}</span>
                  {p.id === activeId && <Badge tone="green">Active</Badge>}
                </div>
                {p.description && <p className="mt-1 line-clamp-2 text-[12.5px] text-muted">{p.description}</p>}
                <div className="mt-2.5 flex gap-3 text-[12px] text-faint">
                  <span>
                    {p.conversation_count} conversation{p.conversation_count === 1 ? '' : 's'}
                  </span>
                  <span>Updated {fmtAgo(p.updated_at)}</span>
                </div>
              </button>
            ))}
          </div>
          {project ? <ProjectDetail key={project.id} project={project} /> : <Card className="p-8 text-center text-muted">Loading…</Card>}
        </div>
      )}
      <NewProjectModal open={creating} onClose={() => setCreating(false)} />
    </Page>
  )
}

function ProjectDetail({ project }: { project: LiveProject }): JSX.Element {
  const [tab, setTab] = useState<'overview' | 'files' | 'generated' | 'conversations'>('overview')
  const setPage = useApp((s) => s.setPage)
  const toast = useApp((s) => s.toast)
  const activeId = useProjects((s) => s.activeId)
  const { update, remove, setActive } = useProjects.getState()
  const [deleting, setDeleting] = useState(false)
  const [editingFolder, setEditingFolder] = useState(false)

  const openInWorkspace = (mode: 'chat' | 'autonomous'): void => {
    setActive(project.id)
    useChat.getState().newChat()
    useRun.getState().setMode(mode)
    setPage('workspace')
  }

  return (
    <Card className="min-w-0">
      <div className="flex items-start gap-4 px-6 pt-5">
        <div className="min-w-0 flex-1">
          <h2 className="text-[19px] font-semibold tracking-[-0.015em]">{project.name}</h2>
          <div className="mt-1.5 flex flex-wrap items-center gap-2 text-[12.5px] text-muted">
            <Link2 className="h-3.5 w-3.5" />
            {project.folder ? (
              <>
                <code className="max-w-[420px] truncate font-mono text-[12px]" title={project.folder}>
                  {project.folder}
                </code>
                {!project.folder_exists ? (
                  <Badge tone="red" icon={AlertTriangle}>
                    Folder missing
                  </Badge>
                ) : project.folder_mode ? (
                  <Badge tone={project.folder_mode === 'readwrite' ? 'green' : 'blue'}>{project.folder_mode === 'readwrite' ? 'Read & write' : 'Read only'}</Badge>
                ) : (
                  <Badge tone="amber">Not connected to tools</Badge>
                )}
              </>
            ) : (
              <span className="text-faint">No folder: agents work in Orqis's scratch folder</span>
            )}
            <button className="text-[12px] font-medium text-brand-ink hover:underline" onClick={() => setEditingFolder(true)}>
              {project.folder ? 'Change' : 'Connect a folder'}
            </button>
          </div>
        </div>
        <div className="flex shrink-0 gap-2">
          <Button icon={Layers} onClick={() => openInWorkspace('autonomous')}>
            New task
          </Button>
          <Button variant="primary" icon={MessageSquarePlus} onClick={() => openInWorkspace('chat')}>
            New chat
          </Button>
        </div>
      </div>
      {activeId === project.id && <p className="mx-6 mt-2 text-[12px] text-brand-ink">New chats and tasks in the Workspace go into this project.</p>}
      <Tabs
        className="mx-6 mt-4"
        value={tab}
        onChange={setTab}
        tabs={[
          { id: 'overview', label: 'Instructions & memory' },
          { id: 'files', label: 'Files' },
          { id: 'generated', label: 'Generated' },
          { id: 'conversations', label: `Conversations (${project.conversation_count})` }
        ]}
      />
      <div className="p-6">
        {tab === 'overview' && <Overview project={project} />}
        {tab === 'files' && <FileExplorer project={project} />}
        {tab === 'generated' && <Generated project={project} />}
        {tab === 'conversations' && <Conversations project={project} />}
        {tab === 'overview' && (
          <div className="mt-6 flex justify-end border-t border-line pt-5">
            <Button variant="danger" size="sm" icon={Trash2} onClick={() => setDeleting(true)}>
              Delete project
            </Button>
          </div>
        )}
      </div>
      <Modal open={deleting} onClose={() => setDeleting(false)} title={`Delete “${project.name}”?`} width={460}>
        <div className="space-y-4 p-5 text-[13.5px]">
          <p>The project's instructions and memory are deleted. Its conversations stay in History, and its folder and files are not touched.</p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setDeleting(false)}>Cancel</Button>
            <Button
              variant="danger"
              onClick={() => {
                void remove(project.id).then(() => toast(`Project “${project.name}” deleted`))
                setDeleting(false)
              }}
            >
              Delete project
            </Button>
          </div>
        </div>
      </Modal>
      <FolderModal
        open={editingFolder}
        onClose={() => setEditingFolder(false)}
        initial={project.folder ?? ''}
        onSave={async (folder, mode) => {
          if (await update(project.id, { folder, mode })) {
            toast(folder ? 'Folder connected' : 'Folder removed from the project')
            setEditingFolder(false)
          }
        }}
      />
    </Card>
  )
}

function Overview({ project }: { project: LiveProject }): JSX.Element {
  const update = useProjects((s) => s.update)
  const toast = useApp((s) => s.toast)
  const [instructions, setInstructions] = useState(project.instructions)
  const [description, setDescription] = useState(project.description)
  const [memo, setMemo] = useState('')
  useEffect(() => setInstructions(project.instructions), [project.instructions])
  useEffect(() => setDescription(project.description), [project.description])
  const dirty = instructions !== project.instructions || description !== project.description

  return (
    <div className="grid grid-cols-2 gap-6">
      <div className="space-y-4">
        <Field label="Description">
          <input value={description} onChange={(e) => setDescription(e.target.value)} maxLength={500} placeholder="What is this project about?" className={inputCls} />
        </Field>
        <Field label="Project instructions" hint="Added to the system prompt of every chat, the planner and every agent in this project.">
          <textarea
            value={instructions}
            onChange={(e) => setInstructions(e.target.value)}
            rows={8}
            maxLength={8000}
            placeholder="e.g. Amounts are in EUR. Save charts to the charts/ folder. Write reports in British English."
            className={cn(inputCls, 'resize-none leading-relaxed')}
          />
        </Field>
        <div className="flex justify-end">
          <Button
            size="sm"
            variant="primary"
            disabled={!dirty}
            onClick={() => void update(project.id, { instructions, description }).then((ok) => ok && toast('Project saved'))}
          >
            Save
          </Button>
        </div>
      </div>
      <div>
        <div className="mb-1.5 flex items-center gap-2 text-[12.5px] font-medium">
          <Brain className="h-4 w-4 text-muted" /> Persistent memory
        </div>
        <p className="mb-3 text-[12px] text-muted">Facts every chat and agent in this project is told. Keep them short.</p>
        <ul className="space-y-1.5">
          {project.memory.map((m, i) => (
            <li key={`${i}-${m}`} className="group flex items-start gap-2 rounded-xl bg-surface-2 px-3 py-2 text-[13px]">
              <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand" />
              <span className="flex-1">{m}</span>
              <button
                aria-label="Forget"
                title="Forget"
                onClick={() => void update(project.id, { memory: project.memory.filter((_, j) => j !== i) })}
                className="text-faint opacity-0 hover:text-danger focus:opacity-100 group-hover:opacity-100"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </li>
          ))}
          {project.memory.length === 0 && <li className="text-[12.5px] text-faint">Nothing remembered yet.</li>}
        </ul>
        <form
          className="mt-3 flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (!memo.trim()) return
            void update(project.id, { memory: [...project.memory, memo.trim()] }).then((ok) => ok && setMemo(''))
          }}
        >
          <input value={memo} onChange={(e) => setMemo(e.target.value)} maxLength={500} placeholder="Add something to remember…" className={inputCls} />
          <Button type="submit" size="md" icon={Plus} disabled={!memo.trim()}>
            Add
          </Button>
        </form>
      </div>
    </div>
  )
}

function flatten(nodes: ProjectFileNode[], prefix = ''): (ProjectFileNode & { rel: string })[] {
  return nodes.flatMap((n) => {
    const rel = prefix ? `${prefix}/${n.name}` : n.name
    return n.type === 'dir' ? flatten(n.children ?? [], rel) : [{ ...n, rel }]
  })
}

function FileExplorer({ project }: { project: LiveProject }): JSX.Element {
  const [q, setQ] = useState('')
  const [data, setData] = useState<{ tree: ProjectFileNode[]; truncated: boolean } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = useCallback(() => {
    setError(null)
    projectFiles(project.id)
      .then(setData)
      .catch((e) => setError(String(e)))
  }, [project.id])
  useEffect(load, [load, project.folder])
  const matches = useMemo(() => (q && data ? flatten(data.tree).filter((f) => f.rel.toLowerCase().includes(q.toLowerCase())) : []), [q, data])

  if (!project.folder) return <Empty icon={Folder} title="No folder connected" hint="Connect a folder to browse it here and let agents work in it." />
  if (!project.folder_exists) return <Empty icon={AlertTriangle} title="The folder no longer exists" hint={project.folder} />
  if (error) return <p className="text-[12.5px] text-danger">{error}</p>
  if (!data) return <p className="py-6 text-center text-[12.5px] text-muted">Loading…</p>
  return (
    <div>
      <div className="mb-4 flex gap-2">
        <div className="relative flex-1">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-faint" />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search project files…" className={cn(inputCls, 'pl-9')} />
        </div>
        <Button iconOnly aria-label="Refresh" title="Refresh" onClick={load}>
          <RefreshCw className="h-4 w-4" />
        </Button>
        {window.orqis?.openPath && project.folder && (
          <Button icon={ExternalLink} onClick={() => void window.orqis?.openPath(project.folder as string)}>
            Open folder
          </Button>
        )}
      </div>
      {q ? (
        matches.length ? (
          <ul className="space-y-0.5">
            {matches.map((f) => (
              <FileRow key={f.rel} node={f} label={f.rel} depth={0} />
            ))}
          </ul>
        ) : (
          <p className="py-6 text-center text-[12.5px] text-muted">No files match “{q}”.</p>
        )
      ) : data.tree.length ? (
        <Tree nodes={data.tree} depth={0} />
      ) : (
        <Empty icon={Folder} title="This folder is empty" />
      )}
      {data.truncated && <p className="mt-3 text-[12px] text-faint">Showing the first 600 items.</p>}
    </div>
  )
}

function Tree({ nodes, depth }: { nodes: ProjectFileNode[]; depth: number }): JSX.Element {
  return (
    <ul>
      {nodes.map((n) => (n.type === 'dir' ? <DirNode key={n.name} node={n} depth={depth} /> : <FileRow key={n.name} node={n} label={n.name} depth={depth} />))}
    </ul>
  )
}

function DirNode({ node, depth }: { node: ProjectFileNode; depth: number }): JSX.Element {
  const [open, setOpen] = useState(depth === 0 && (node.children?.length ?? 0) <= 12)
  return (
    <li>
      <button
        onClick={() => setOpen(!open)}
        className="flex w-full items-center gap-2 rounded-lg py-1.5 pr-2 text-left text-[13px] hover:bg-surface-2"
        style={{ paddingLeft: 8 + depth * 18 }}
      >
        {open ? <ChevronDown className="h-3.5 w-3.5 text-faint" /> : <ChevronRight className="h-3.5 w-3.5 text-faint" />}
        <Folder className="h-4 w-4 text-brand" />
        <span className="flex-1">{node.name}</span>
      </button>
      {open && node.children && <Tree nodes={node.children} depth={depth + 1} />}
    </li>
  )
}

function FileRow({ node, label, depth }: { node: ProjectFileNode; label: string; depth: number }): JSX.Element {
  return (
    <li>
      <button
        onDoubleClick={() => node.path && void window.orqis?.openPath(node.path)}
        title={node.path ? 'Double-click to open' : undefined}
        className="flex w-full items-center gap-2 rounded-lg py-1.5 pr-2 text-left text-[13px] hover:bg-surface-2"
        style={{ paddingLeft: 8 + depth * 18 }}
      >
        <span className="w-3.5" />
        <File className="h-4 w-4 text-muted" />
        <span className={cn('flex-1 truncate', label.includes('/') && 'font-mono text-[12.5px]')}>{label}</span>
        {node.generated && <Badge tone="green">by agents</Badge>}
        <span className="w-16 text-right text-[12px] text-faint">{fmtSize(node.size)}</span>
      </button>
    </li>
  )
}

function Generated({ project }: { project: LiveProject }): JSX.Element {
  const [items, setItems] = useState<ProjectArtifact[] | null>(null)
  const setPage = useApp((s) => s.setPage)
  useEffect(() => {
    projectArtifacts(project.id)
      .then(setItems)
      .catch(() => setItems([]))
  }, [project.id])
  if (!items) return <p className="py-6 text-center text-[12.5px] text-muted">Loading…</p>
  if (!items.length) return <Empty icon={Sparkles} title="No generated files yet" hint="Files that agents create or change in this project's tasks show up here." />
  return (
    <ul className="grid grid-cols-2 gap-3">
      {items.map((f) => (
        <li key={f.path} className={cn('flex items-center gap-3 rounded-xl border border-line px-3 py-2.5', !f.exists && 'opacity-60')}>
          <FileText className="h-5 w-5 shrink-0 text-brand" />
          <div className="min-w-0 flex-1">
            <button
              className="block max-w-full truncate text-left text-[13.5px] font-medium hover:underline disabled:no-underline"
              disabled={!f.exists}
              title={f.path}
              onClick={() => void window.orqis?.openPath(f.path)}
            >
              {f.name}
            </button>
            <button
              className="block max-w-full truncate text-left text-[12px] text-muted hover:text-ink"
              title="Open the task"
              onClick={() => void openTask(f.conversation_id).then(() => setPage('workspace'))}
            >
              {f.exists ? f.task : 'Deleted since'} {f.agent ? `· ${f.agent}` : ''}
            </button>
          </div>
          <span className="text-[12px] text-muted">{fmtSize(f.size)}</span>
        </li>
      ))}
    </ul>
  )
}

function Conversations({ project }: { project: LiveProject }): JSX.Element {
  const [items, setItems] = useState<ConversationSummary[] | null>(null)
  const setPage = useApp((s) => s.setPage)
  useEffect(() => {
    api<{ conversations: ConversationSummary[] }>(`/api/conversations?project=${encodeURIComponent(project.id)}`)
      .then((r) => setItems(r.conversations))
      .catch(() => setItems([]))
  }, [project.id, project.conversation_count])
  if (!items) return <p className="py-6 text-center text-[12.5px] text-muted">Loading…</p>
  if (!items.length) return <Empty icon={MessageSquare} title="No conversations yet" hint="Start a chat or task from this project and it will be listed here." />
  const open = async (c: ConversationSummary): Promise<void> => {
    if (c.kind === 'task') await openTask(c.id)
    else {
      await useChat.getState().open(c.id)
      useRun.getState().setMode('chat')
    }
    setPage('workspace')
  }
  return (
    <ul className="divide-y divide-line">
      {items.map((c) => (
        <li key={c.id}>
          <button className="flex w-full items-center gap-3 py-2.5 text-left hover:bg-surface-2" onClick={() => void open(c)}>
            {c.kind === 'task' ? <Layers className="h-4 w-4 shrink-0 text-muted" /> : <MessageSquare className="h-4 w-4 shrink-0 text-muted" />}
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13.5px] font-medium">{c.title}</div>
              <div className="truncate text-[12px] text-muted">{c.preview}</div>
            </div>
            <span className="shrink-0 text-[12px] text-faint">{fmtAgo(c.updated_at)}</span>
          </button>
        </li>
      ))}
    </ul>
  )
}

function FolderPicker({ folder, setFolder }: { folder: string; setFolder: (v: string) => void }): JSX.Element {
  const toast = useApp((s) => s.toast)
  return (
    <div className="flex gap-2">
      <input value={folder} onChange={(e) => setFolder(e.target.value)} placeholder="C:\Users\me\Documents\…" className={cn(inputCls, 'font-mono text-[12.5px]')} />
      <Button
        type="button"
        icon={FolderPlus}
        onClick={async () => {
          if (!window.orqis?.pickFolder) return toast('Choosing folders needs the desktop app; type the full path instead.', 'error')
          const path = await window.orqis.pickFolder()
          if (path) setFolder(path)
        }}
      >
        Browse
      </Button>
    </div>
  )
}

function AccessMode({ mode, setMode }: { mode: 'read' | 'readwrite'; setMode: (m: 'read' | 'readwrite') => void }): JSX.Element {
  return (
    <Field label="Agent access" hint="Writes still follow the permissions on the Tools page (by default Orqis asks first). A folder that's already connected keeps its access.">
      <Segmented<'read' | 'readwrite'>
        value={mode}
        onChange={setMode}
        options={[
          { id: 'readwrite', label: 'Read & write' },
          { id: 'read', label: 'Read only' }
        ]}
      />
    </Field>
  )
}

function NewProjectModal({ open, onClose }: { open: boolean; onClose: () => void }): JSX.Element {
  const create = useProjects((s) => s.create)
  const toast = useApp((s) => s.toast)
  const [name, setName] = useState('')
  const [folder, setFolder] = useState('')
  const [description, setDescription] = useState('')
  const [mode, setMode] = useState<'read' | 'readwrite'>('readwrite')
  const [busy, setBusy] = useState(false)
  return (
    <Modal open={open} onClose={onClose} title="New project">
      <form
        className="space-y-4 p-5"
        onSubmit={async (e) => {
          e.preventDefault()
          setBusy(true)
          const p = await create({ name: name.trim(), folder: folder.trim() || undefined, mode, description: description.trim() })
          setBusy(false)
          if (!p) return
          toast(`Project “${p.name}” created`)
          setName('')
          setFolder('')
          setDescription('')
          onClose()
        }}
      >
        <Field label="Name">
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} placeholder="e.g. Customer churn study" className={inputCls} />
        </Field>
        <Field label="Description (optional)">
          <input value={description} onChange={(e) => setDescription(e.target.value)} maxLength={500} className={inputCls} />
        </Field>
        <Field label="Folder (optional)" hint="Agents work here by default in this project. It's added to the folders on the Tools page.">
          <FolderPicker folder={folder} setFolder={setFolder} />
        </Field>
        {folder.trim() && <AccessMode mode={mode} setMode={setMode} />}
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" disabled={!name.trim() || busy}>
            Create project
          </Button>
        </div>
      </form>
    </Modal>
  )
}

function FolderModal({ open, onClose, initial, onSave }: { open: boolean; onClose: () => void; initial: string; onSave: (folder: string, mode: 'read' | 'readwrite') => Promise<void> }): JSX.Element {
  const [folder, setFolder] = useState(initial)
  const [mode, setMode] = useState<'read' | 'readwrite'>('readwrite')
  useEffect(() => setFolder(initial), [initial, open])
  return (
    <Modal open={open} onClose={onClose} title="Project folder">
      <form
        className="space-y-4 p-5"
        onSubmit={(e) => {
          e.preventDefault()
          void onSave(folder.trim(), mode)
        }}
      >
        <Field label="Folder" hint="Leave empty to remove the folder from the project (it stays connected on the Tools page).">
          <FolderPicker folder={folder} setFolder={setFolder} />
        </Field>
        {folder.trim() && <AccessMode mode={mode} setMode={setMode} />}
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" disabled={folder.trim() === initial}>
            Save
          </Button>
        </div>
      </form>
    </Modal>
  )
}
