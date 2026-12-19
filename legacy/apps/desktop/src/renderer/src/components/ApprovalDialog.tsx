import { useEffect } from 'react'
import { ShieldAlert } from 'lucide-react'
import { Button, Modal } from '@/components/ui'
import { useApp } from '@/store/app'
import { useTools } from '@/store/tools'

/** Shows the oldest pending tool approval wherever the user is in the app. */
export function ApprovalDialog(): JSX.Element | null {
  const approvals = useTools((s) => s.approvals)
  const groups = useTools((s) => s.info?.groups)
  const answer = useTools((s) => s.answer)
  const setPage = useApp((s) => s.setPage)
  const req = approvals[0]
  const group = groups?.find((g) => g.id === req?.group)

  // Bring the window's attention to the request.
  useEffect(() => {
    if (req && document.hidden) new Notification('Orqis needs your approval', { body: req.title })
  }, [req])

  if (!req) return null
  const isCode = req.tool === 'run_python' || req.tool === 'run_command'
  return (
    <Modal open onClose={() => void answer(req.id, false)} title="Allow this action?" width={600}>
      <div className="p-5">
        <div className="flex items-start gap-3">
          <span className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-warn-soft text-warn">
            <ShieldAlert className="h-5 w-5" />
          </span>
          <div className="min-w-0">
            <div className="text-[15px] font-semibold">{req.title}</div>
            <div className="text-[12.5px] text-muted">
              {group?.name ?? req.group} · requested by an agent{approvals.length > 1 ? ` · ${approvals.length - 1} more waiting` : ''}
            </div>
          </div>
        </div>
        {req.detail && (
          <pre className={`mt-4 max-h-64 overflow-auto whitespace-pre-wrap rounded-xl border border-line bg-surface-2 p-3 text-[12px] ${isCode ? 'font-mono' : ''}`}>{req.detail}</pre>
        )}
        <div className="mt-5 flex flex-wrap items-center gap-2">
          {req.context.conversation_id && (
            <Button variant="ghost" size="sm" onClick={() => setPage(req.context.session_id ? 'assistant' : 'workspace')}>
              Show conversation
            </Button>
          )}
          <div className="flex-1" />
          <Button onClick={() => void answer(req.id, false)}>Deny</Button>
          {!group?.always_ask && !req.context.session_id && (
            <Button onClick={() => void answer(req.id, true, true)} title={`Stop asking for "${group?.name ?? req.group}"`}>
              Always allow
            </Button>
          )}
          <Button variant="primary" onClick={() => void answer(req.id, true)}>
            Allow once
          </Button>
        </div>
      </div>
    </Modal>
  )
}
