import { useMemo, useState } from 'react'
import { Brain, ChevronDown, ChevronRight, File, FileText, Folder, FolderOpen, FolderPlus, Link2, MessageSquarePlus, Plus, Search, Sparkles, Trash2 } from 'lucide-react'
import { Badge, Button, Card, Empty, Field, Modal, Page, PageHeader, Tabs, inputCls } from '@/components/ui'
import type { FileNode, Project } from '@/data/types'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { useRun } from '@/store/run'
import { LiveProjectsPage } from './LiveProjects'

export function ProjectsPage(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  return live ? <LiveProjectsPage /> : <DemoProjectsPage />
}

function DemoProjectsPage(): JSX.Element {
  const projects = useApp((s) => s.projects)
  const activeId = useApp((s) => s.activeProjectId)
  const setActive = useApp((s) => s.setActiveProject)
  const [creating, setCreating] = useState(false)
  const project = projects.find((p) => p.id === activeId) ?? projects[0]

  return (
    <Page>
      <PageHeader
        title="Projects"
        subtitle="Connect local folders, give Orqis project-specific instructions and keep persistent memory."
        actions={
          <Button variant="primary" icon={Plus} onClick={() => setCreating(true)}>
            New project
          </Button>
        }
      />
      <div className="grid grid-cols-[300px_1fr] gap-5">
        <div className="space-y-2">
          {projects.map((p) => (
            <button
              key={p.id}
              onClick={() => setActive(p.id)}
              className={cn(
                'w-full rounded-2xl border p-4 text-left transition-colors',
                p.id === project?.id ? 'border-brand/40 bg-brand-soft/60' : 'border-line bg-surface hover:bg-surface-2'
              )}
            >
              <div className="flex items-center gap-2.5">
                <FolderOpen className={cn('h-[18px] w-[18px]', p.id === project?.id ? 'text-brand-ink' : 'text-muted')} />
                <span className="flex-1 truncate text-[14px] font-semibold">{p.name}</span>
              </div>
              <p className="mt-1 line-clamp-2 text-[12.5px] text-muted">{p.description}</p>
              <div className="mt-2.5 flex gap-3 text-[12px] text-faint">
                <span>{p.tasks} tasks</span>
                <span>Updated {p.updated}</span>
              </div>
            </button>
          ))}
        </div>
        {project ? <ProjectDetail key={project.id} project={project} /> : <Card><Empty icon={FolderOpen} title="No projects yet" /></Card>}
      </div>
      <NewProjectModal open={creating} onClose={() => setCreating(false)} />
    </Page>
  )
}

function ProjectDetail({ project }: { project: Project }): JSX.Element {
  const [tab, setTab] = useState<'overview' | 'files' | 'artifacts'>('overview')
  const update = useApp((s) => s.updateProject)
  const setPage = useApp((s) => s.setPage)
  const toast = useApp((s) => s.toast)
  const setMode = useRun((s) => s.setMode)
  const [instructions, setInstructions] = useState(project.instructions)
  const [memo, setMemo] = useState('')
  const generated = useMemo(() => flatten(project.files).filter((f) => f.generated), [project.files])

  return (
    <Card className="min-w-0">
      <div className="flex items-start gap-4 px-6 pt-5">
        <div className="min-w-0 flex-1">
          <h2 className="text-[19px] font-semibold tracking-[-0.015em]">{project.name}</h2>
          <div className="mt-1.5 flex items-center gap-2 text-[12.5px] text-muted">
            <Link2 className="h-3.5 w-3.5" />
            <code className="truncate font-mono text-[12px]">{project.folder}</code>
            <Badge tone="green" className="ml-1">
              Connected
            </Badge>
          </div>
        </div>
        <Button
          variant="primary"
          icon={MessageSquarePlus}
          onClick={() => {
            setMode('autonomous')
            setPage('workspace')
          }}
        >
          Open in Workspace
        </Button>
      </div>
      <Tabs
        className="mx-6 mt-4"
        value={tab}
        onChange={setTab}
        tabs={[
          { id: 'overview', label: 'Instructions & memory' },
          { id: 'files', label: 'Files' },
          { id: 'artifacts', label: `Generated (${generated.length})` }
        ]}
      />
      <div className="p-6">
        {tab === 'overview' && (
          <div className="grid grid-cols-2 gap-6">
            <div>
              <Field label="Project instructions" hint="Added to every agent's system prompt in this project.">
                <textarea value={instructions} onChange={(e) => setInstructions(e.target.value)} rows={8} className={cn(inputCls, 'resize-none leading-relaxed')} />
              </Field>
              <div className="mt-3 flex justify-end">
                <Button
                  size="sm"
                  variant="primary"
                  disabled={instructions === project.instructions}
                  onClick={() => {
                    update(project.id, { instructions })
                    toast('Project instructions saved')
                  }}
                >
                  Save instructions
                </Button>
              </div>
            </div>
            <div>
              <div className="mb-1.5 flex items-center gap-2 text-[12.5px] font-medium">
                <Brain className="h-4 w-4 text-muted" /> Persistent memory
              </div>
              <p className="mb-3 text-[12px] text-muted">Facts Orqis remembers across conversations in this project.</p>
              <ul className="space-y-1.5">
                {project.memory.map((m, i) => (
                  <li key={i} className="group flex items-start gap-2 rounded-xl bg-surface-2 px-3 py-2 text-[13px]">
                    <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand" />
                    <span className="flex-1">{m}</span>
                    <button
                      aria-label="Forget"
                      onClick={() => update(project.id, { memory: project.memory.filter((_, j) => j !== i) })}
                      className="text-faint opacity-0 hover:text-danger group-hover:opacity-100"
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
                  update(project.id, { memory: [...project.memory, memo.trim()] })
                  setMemo('')
                }}
              >
                <input value={memo} onChange={(e) => setMemo(e.target.value)} placeholder="Add something to remember…" className={inputCls} />
                <Button type="submit" size="md" icon={Plus} disabled={!memo.trim()}>
                  Add
                </Button>
              </form>
            </div>
          </div>
        )}
        {tab === 'files' && <FileExplorer files={project.files} />}
        {tab === 'artifacts' &&
          (generated.length ? (
            <ul className="grid grid-cols-2 gap-3">
              {generated.map((f) => (
                <li key={f.name} className="flex items-center gap-3 rounded-xl border border-line px-3 py-2.5">
                  <FileText className="h-5 w-5 text-brand" />
                  <span className="flex-1 truncate text-[13.5px]">{f.name}</span>
                  <span className="text-[12px] text-muted">{f.size}</span>
                </li>
              ))}
            </ul>
          ) : (
            <Empty icon={Sparkles} title="No generated files yet" hint="Files created by agents in this project will show up here." />
          ))}
      </div>
    </Card>
  )
}

function flatten(nodes: FileNode[], prefix = ''): (FileNode & { path: string })[] {
  return nodes.flatMap((n) => {
    const path = prefix ? `${prefix}/${n.name}` : n.name
    return n.type === 'dir' ? flatten(n.children ?? [], path) : [{ ...n, path }]
  })
}

function FileExplorer({ files }: { files: FileNode[] }): JSX.Element {
  const [q, setQ] = useState('')
  const matches = useMemo(() => (q ? flatten(files).filter((f) => f.path.toLowerCase().includes(q.toLowerCase())) : []), [q, files])
  return (
    <div>
      <div className="relative mb-4">
        <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-faint" />
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search project files…" className={cn(inputCls, 'pl-9')} />
      </div>
      {q ? (
        matches.length ? (
          <ul className="space-y-0.5">
            {matches.map((f) => (
              <li key={f.path} className="flex items-center gap-2.5 rounded-lg px-2 py-1.5 text-[13px] hover:bg-surface-2">
                <File className="h-4 w-4 text-muted" />
                <span className="flex-1 font-mono text-[12.5px]">{f.path}</span>
                <span className="text-[12px] text-faint">{f.size}</span>
              </li>
            ))}
          </ul>
        ) : (
          <p className="py-6 text-center text-[12.5px] text-muted">No files match “{q}”.</p>
        )
      ) : files.length ? (
        <Tree nodes={files} depth={0} />
      ) : (
        <Empty icon={Folder} title="This folder is empty" />
      )}
    </div>
  )
}

function Tree({ nodes, depth }: { nodes: FileNode[]; depth: number }): JSX.Element {
  return (
    <ul>
      {nodes.map((n) => (
        <TreeNode key={n.name} node={n} depth={depth} />
      ))}
    </ul>
  )
}

function TreeNode({ node, depth }: { node: FileNode; depth: number }): JSX.Element {
  const [open, setOpen] = useState(true)
  const dir = node.type === 'dir'
  return (
    <li>
      <button
        onClick={() => dir && setOpen(!open)}
        className="flex w-full items-center gap-2 rounded-lg py-1.5 pr-2 text-left text-[13px] hover:bg-surface-2"
        style={{ paddingLeft: 8 + depth * 18 }}
      >
        {dir ? open ? <ChevronDown className="h-3.5 w-3.5 text-faint" /> : <ChevronRight className="h-3.5 w-3.5 text-faint" /> : <span className="w-3.5" />}
        {dir ? <Folder className="h-4 w-4 text-brand" /> : <File className="h-4 w-4 text-muted" />}
        <span className="flex-1">{node.name}</span>
        {node.generated && <Badge tone="green">generated</Badge>}
        {node.size && <span className="w-16 text-right text-[12px] text-faint">{node.size}</span>}
      </button>
      {dir && open && node.children && <Tree nodes={node.children} depth={depth + 1} />}
    </li>
  )
}

function NewProjectModal({ open, onClose }: { open: boolean; onClose: () => void }): JSX.Element {
  const addProject = useApp((s) => s.addProject)
  const toast = useApp((s) => s.toast)
  const [name, setName] = useState('')
  const [folder, setFolder] = useState('')
  return (
    <Modal open={open} onClose={onClose} title="New project">
      <form
        className="space-y-4 p-5"
        onSubmit={(e) => {
          e.preventDefault()
          addProject(name.trim(), folder.trim() || 'Not connected')
          toast(`Project “${name.trim()}” created`)
          setName('')
          setFolder('')
          onClose()
        }}
      >
        <Field label="Name">
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Customer churn study" className={inputCls} />
        </Field>
        <Field label="Workspace folder" hint="Agents can only read and write inside connected folders.">
          <div className="flex gap-2">
            <input value={folder} onChange={(e) => setFolder(e.target.value)} placeholder="C:\Users\me\Documents\…" className={cn(inputCls, 'font-mono text-[12.5px]')} />
            <label className="inline-flex h-9 cursor-pointer items-center gap-2 rounded-xl border border-line px-3 text-[13px] font-medium hover:bg-surface-2">
              <FolderPlus className="h-4 w-4" /> Browse
              <input
                type="file"
                hidden
                onChange={(e) => {
                  const f = e.target.files?.[0] as (File & { webkitRelativePath: string }) | undefined
                  if (f) setFolder(f.webkitRelativePath.split('/')[0])
                }}
                {...({ webkitdirectory: '' } as Record<string, string>)}
              />
            </label>
          </div>
        </Field>
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" disabled={!name.trim()}>
            Create project
          </Button>
        </div>
      </form>
    </Modal>
  )
}
