import { useEffect, useState } from 'react'
import { Download, History as HistoryIcon, MessageSquare, Search, Trash2, Workflow } from 'lucide-react'
import { api } from '@/api/client'
import { Badge, Button, Card, Empty, Modal, Page, PageHeader, inputCls } from '@/components/ui'
import { cn, downloadText } from '@/lib/util'
import { useApp } from '@/store/app'
import { useChat, type ConversationSummary, type LiveMessage } from '@/store/chat'
import { useAssistant } from '@/store/assistant'
import { useModels } from '@/store/models'
import { openTask } from '@/store/liveRuns'
import { useRun } from '@/store/run'

const when = (ts: number): string => {
  const d = new Date(ts * 1000)
  const today = new Date()
  const sameDay = d.toDateString() === today.toDateString()
  return sameDay ? `Today, ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}` : d.toLocaleDateString([], { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })
}

/** One-line preview without markdown syntax ("# Report ## Summary **x**" → "Report Summary x"). */
const plain = (md: string): string =>
  md
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/(^|\s)(#{1,6}|>|[-*+]|\d+\.)\s+/g, '$1')
    .replace(/[*_`~]+/g, '')
    .replace(/\s+/g, ' ')
    .trim()

export function LiveHistoryPage(): JSX.Element {
  const conversations = useChat((s) => s.conversations)
  const refreshList = useChat((s) => s.refreshList)
  const models = useModels((s) => s.models)
  const setPage = useApp((s) => s.setPage)
  const toast = useApp((s) => s.toast)
  const [q, setQ] = useState('')
  const [confirm, setConfirm] = useState<ConversationSummary | null>(null)

  useEffect(() => {
    const t = setTimeout(() => void refreshList(q || undefined), 200)
    return () => clearTimeout(t)
  }, [q, refreshList])

  const open = async (c: ConversationSummary): Promise<void> => {
    if (c.kind === 'assistant') {
      await useAssistant.getState().open(c.id)
      setPage('assistant')
      return
    }
    if (c.kind === 'task') {
      await openTask(c.id)
    } else {
      useRun.getState().setMode('chat')
      await useChat.getState().open(c.id)
    }
    setPage('workspace')
  }

  const exportJson = async (c: ConversationSummary): Promise<void> => {
    const full = await api<{ messages: LiveMessage[] }>(`/api/conversations/${c.id}`)
    downloadText(`${c.title.replace(/[^\w-]+/g, '_')}.json`, JSON.stringify(full, null, 2), 'application/json')
    toast('Conversation exported')
  }

  return (
    <Page>
      <PageHeader title="History" subtitle="Chats and agent tasks, stored locally in .orqis/orqis.db." />
      <div className="relative mb-4 max-w-[420px]">
        <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-faint" />
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search titles and messages…" className={cn(inputCls, 'pl-9')} />
      </div>
      <Card>
        {conversations.length === 0 ? (
          <Empty icon={HistoryIcon} title={q ? 'Nothing found' : 'No conversations yet'} hint={q ? 'Try different words.' : 'Chats you have in the Workspace are saved here.'} />
        ) : (
          <ul className="divide-y divide-line">
            {conversations.map((c) => (
              <li key={c.id} className="group flex items-center gap-4 px-5 py-3.5 hover:bg-surface-2/60">
                {c.kind === 'task' ? <Workflow className="h-[18px] w-[18px] shrink-0 text-muted" /> : <MessageSquare className="h-[18px] w-[18px] shrink-0 text-muted" />}
                <button className="min-w-0 flex-1 text-left" onClick={() => void open(c)}>
                  <div className="truncate text-[13.5px] font-medium">{c.title}</div>
                  <div className="truncate text-[12px] text-muted">{plain(c.preview) || 'No messages'}</div>
                </button>
                <Badge tone={c.kind === 'task' ? 'blue' : 'gray'}>{c.kind === 'task' ? 'Agent task' : c.kind === 'assistant' ? 'Assistant' : 'Chat'}</Badge>
                {c.last_model && <Badge tone="gray">{models.find((m) => m.id === c.last_model)?.name ?? c.last_model}</Badge>}
                <span className="tabular w-20 text-right text-[12.5px] text-muted">{c.message_count} msgs</span>
                <span className="w-36 text-right text-[12.5px] text-muted">{when(c.updated_at)}</span>
                <div className="flex gap-1 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
                  <Button size="sm" variant="ghost" iconOnly aria-label="Export" title="Export as JSON" onClick={() => void exportJson(c)}>
                    <Download className="h-4 w-4" />
                  </Button>
                  <Button size="sm" variant="ghost" iconOnly aria-label="Delete" title="Delete" onClick={() => setConfirm(c)}>
                    <Trash2 className="h-4 w-4" />
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </Card>
      <Modal open={!!confirm} onClose={() => setConfirm(null)} title="Delete conversation?" width={440}>
        <div className="p-5">
          <p className="text-[13.5px]">
            “{confirm?.title}” and its {confirm?.message_count} messages will be removed from this computer. This can't be undone.
          </p>
          <div className="mt-5 flex justify-end gap-2">
            <Button onClick={() => setConfirm(null)}>Cancel</Button>
            <Button
              variant="danger"
              icon={Trash2}
              onClick={() => {
                if (confirm) void useChat.getState().remove(confirm.id)
                setConfirm(null)
              }}
            >
              Delete
            </Button>
          </div>
        </div>
      </Modal>
    </Page>
  )
}
