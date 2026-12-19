import { useEffect } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { Mic, MicOff, Power, Square } from 'lucide-react'
import { connectEvents } from '@/api/client'
import { Button } from '@/components/ui'
import { useAssistant } from '@/store/assistant'
import { useTools } from '@/store/tools'
import { assistantState } from '@/pages/Assistant'
import { AssistantMicrophone } from '@/components/AssistantMicrophone'
import { AssistantFace } from '@/components/AssistantFace'

export function AssistantOverlay(): JSX.Element {
  const s = useAssistant(x => x.status)
  const transcript = useAssistant(x => x.transcript)
  const approval = useTools(x => x.approvals[0])
  const last = s?.messages.filter(m => m.role === 'assistant').at(-1)
  useEffect(() => {
    void useAssistant.getState().refresh()
    void useTools.getState().refresh()
    return connectEvents({ onEvent: e => {
      if (e.type.startsWith('assistant.')) useAssistant.getState().onEvent(e.type, e.data)
      else if (e.type.startsWith('approval.')) useTools.getState().onEvent(e.type, e.data)
    } })
  }, [])
  return <div className="flex h-screen flex-col rounded-2xl border border-line bg-surface text-ink shadow-pop">
    <div className="drag flex items-center gap-3 border-b border-line p-4"><AssistantFace compact /><span className="flex-1 text-sm font-semibold">Orqis</span>
      <span className="text-[11px] text-muted">Local assistant</span></div>
    <div className="min-h-0 flex-1 overflow-y-auto p-4"><p className="text-sm font-medium" aria-live="polite">{assistantState(s?.state || 'off', s?.muted)}</p>
      <AssistantMicrophone />
      {transcript && <p className="mt-2 text-xs text-muted">You: {transcript}</p>}
      {approval ? <div className="mt-3 rounded-xl border border-warn/40 bg-warn-soft p-3"><p className="text-xs font-semibold">{approval.title}</p>
        <pre className="mt-2 max-h-24 overflow-auto whitespace-pre-wrap text-[11px]">{approval.detail}</pre>
        <div className="mt-3 flex gap-2"><Button size="sm" onClick={() => void useTools.getState().answer(approval.id, false)}>Cancel</Button>
          <Button variant="primary" size="sm" onClick={() => void useTools.getState().answer(approval.id, true)}>Approve</Button></div></div> :
        <div className="prose-chat mt-3 whitespace-pre-wrap break-words text-[13px]">
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{last?.content || `Say “${s?.settings.wake_phrase || 'Hey Orquis'}”${!s || s.settings.wake_phrase.toLowerCase() === 'hey orquis' ? ' (hey or-kiss)' : ''}, or choose Talk now.`}</ReactMarkdown>
        </div>}
      {s?.error && <p className="mt-2 text-xs text-danger" role="alert">{s.error}</p>}</div>
    <div className="flex flex-wrap gap-2 border-t border-line p-3"><Button icon={Mic} size="sm" variant="primary" disabled={!s?.voice || s.muted || s.state === 'awaiting'} onClick={() => void useAssistant.getState().listenNow()}>Talk now</Button>
      <Button icon={s?.muted ? Mic : MicOff} size="sm" onClick={() => useAssistant.getState().mute()}>{s?.muted ? 'Unmute' : 'Mute'}</Button>
      <Button icon={Square} size="sm" onClick={() => void useAssistant.getState().interrupt()}>Stop</Button>
      <Button icon={Power} size="sm" className="ml-auto" onClick={() => void useAssistant.getState().stop()}>End</Button></div>
  </div>
}
