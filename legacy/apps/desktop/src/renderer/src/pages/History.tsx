import { useState } from 'react'
import { ChevronDown, ChevronRight, Download, History as HistoryIcon, Search } from 'lucide-react'
import { Badge, Button, Card, Empty, Page, PageHeader, Segmented, inputCls } from '@/components/ui'
import { HISTORY, modelLabel } from '@/data/mock'
import type { HistoryItem } from '@/data/types'
import { cn, downloadText } from '@/lib/util'
import { useApp } from '@/store/app'
import { useConnection } from '@/store/connection'
import { LiveHistoryPage } from './LiveHistory'
import { LOG_DOT } from '@/workspace/LivePanel'

const STATUS: Record<HistoryItem['status'], { tone: 'green' | 'gray' | 'red'; label: string }> = {
  done: { tone: 'green', label: 'Completed' },
  stopped: { tone: 'gray', label: 'Stopped' },
  failed: { tone: 'red', label: 'Failed' }
}

export function HistoryPage(): JSX.Element {
  const live = useConnection((s) => s.status === 'live')
  return live ? <LiveHistoryPage /> : <DemoHistoryPage />
}

function DemoHistoryPage(): JSX.Element {
  const [q, setQ] = useState('')
  const [kind, setKind] = useState<'all' | 'task' | 'chat'>('all')
  const [open, setOpen] = useState<string | null>('h1')
  const toast = useApp((s) => s.toast)
  const list = HISTORY.filter((h) => (kind === 'all' || h.kind === kind) && `${h.title} ${h.project}`.toLowerCase().includes(q.toLowerCase()))

  return (
    <Page>
      <PageHeader title="History" subtitle="Previous conversations, task runs and their execution logs." />
      <div className="mb-4 flex items-center gap-3">
        <div className="relative max-w-[420px] flex-1">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-faint" />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search history…" className={cn(inputCls, 'pl-9')} />
        </div>
        <Segmented
          value={kind}
          onChange={setKind}
          options={[
            { id: 'all', label: 'All' },
            { id: 'task', label: 'Tasks' },
            { id: 'chat', label: 'Chats' }
          ]}
        />
      </div>
      <Card>
        {list.length === 0 ? (
          <Empty icon={HistoryIcon} title="Nothing found" hint="Try a different search or filter." />
        ) : (
          <ul className="divide-y divide-line">
            {list.map((h) => {
              const expanded = open === h.id
              return (
                <li key={h.id}>
                  <button onClick={() => setOpen(expanded ? null : h.id)} className="flex w-full items-center gap-4 px-5 py-3.5 text-left hover:bg-surface-2/60" aria-expanded={expanded}>
                    {expanded ? <ChevronDown className="h-4 w-4 text-faint" /> : <ChevronRight className="h-4 w-4 text-faint" />}
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13.5px] font-medium">{h.title}</div>
                      <div className="truncate text-[12px] text-muted">{h.project}</div>
                    </div>
                    <Badge tone={h.kind === 'task' ? 'blue' : 'gray'}>{h.kind === 'task' ? 'Task' : 'Chat'}</Badge>
                    <Badge tone={STATUS[h.status].tone}>{STATUS[h.status].label}</Badge>
                    <span className="tabular w-16 text-right text-[12.5px] text-muted">{h.duration}</span>
                    <span className="w-32 text-right text-[12.5px] text-muted">{h.date}</span>
                  </button>
                  {expanded && (
                    <div className="grid animate-fade-in grid-cols-3 gap-6 bg-surface-2/50 px-14 pb-5 pt-2">
                      <dl className="space-y-2 text-[12.5px]">
                        <Row k="Steps" v={String(h.steps)} />
                        <Row k="Tokens" v={h.tokens.toLocaleString()} />
                        <Row k="Agents" v={h.agents.join(', ')} />
                        <Row k="Models" v={h.models.map(modelLabel).join(', ')} />
                      </dl>
                      <div className="col-span-2">
                        <div className="mb-2 flex items-center">
                          <span className="flex-1 text-[12.5px] font-medium">Execution log</span>
                          <Button
                            size="sm"
                            variant="ghost"
                            icon={Download}
                            onClick={() => {
                              downloadText(`${h.id}-log.json`, JSON.stringify(h, null, 2), 'application/json')
                              toast('Log exported')
                            }}
                          >
                            Export
                          </Button>
                        </div>
                        <div className="space-y-1.5 rounded-xl border border-line bg-surface p-3 font-mono text-[11.5px]">
                          {h.log.map((l, i) => (
                            <div key={i} className="flex gap-2">
                              <span className="tabular text-faint">{l.time}</span>
                              <span className={cn('mt-[5px] h-1.5 w-1.5 shrink-0 rounded-full', LOG_DOT[l.level])} />
                              <span>{l.msg}</span>
                            </div>
                          ))}
                        </div>
                      </div>
                    </div>
                  )}
                </li>
              )
            })}
          </ul>
        )}
      </Card>
    </Page>
  )
}

function Row({ k, v }: { k: string; v: string }): JSX.Element {
  return (
    <div>
      <dt className="text-muted">{k}</dt>
      <dd className="mt-0.5">{v}</dd>
    </div>
  )
}
