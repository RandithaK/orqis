import { useEffect, useRef, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { ArrowUp, Check, Globe, Headphones, Mic, MicOff, Monitor, Plus, Power, Settings2, ShieldCheck, Square, Trash2, Volume2 } from 'lucide-react'
import { api, BACKEND_URL } from '@/api/client'
import { Badge, Button, Card, Field, Page, PageHeader, Toggle, inputCls } from '@/components/ui'
import { assistantAudio } from '@/lib/assistantAudio'
import { AssistantMicrophone } from '@/components/AssistantMicrophone'
import { AssistantFace } from '@/components/AssistantFace'
import { cn } from '@/lib/util'
import { useApp } from '@/store/app'
import { useAssistant, type AssistantSettings, type Memory } from '@/store/assistant'
import { useConnection } from '@/store/connection'
import { ToolCalls } from '@/workspace/ToolCalls'

export const assistantState = (state: string, muted = false): string => muted ? 'Microphone muted' : ({
  off: 'Ready when you are', armed: 'Waiting for your wake phrase', listening: 'Listening', thinking: 'Thinking',
  acting: 'Working on your request', awaiting: 'Waiting for your approval', speaking: 'Speaking', error: 'Needs attention'
}[state] || state)

export function AssistantPage(): JSX.Element {
  const s = useAssistant(x => x.status)
  const starting = useAssistant(x => x.starting)
  const transcript = useAssistant(x => x.transcript)
  const live = useConnection(x => x.status === 'live')
  const [text, setText] = useState('')
  const [showSettings, setShowSettings] = useState(false)
  const end = useRef<HTMLDivElement>(null)
  const refresh = useAssistant(x => x.refresh)
  useEffect(() => { void refresh() }, [refresh])
  useEffect(() => {
    const scroller = end.current?.parentElement
    if (scroller && s?.messages.length) scroller.scrollTop = scroller.scrollHeight
  }, [s?.messages.length, s?.state])
  const busy = !!s && ['thinking', 'acting', 'awaiting'].includes(s.state)
  const send = async (): Promise<void> => {
    if (!text.trim() || busy) return
    if (await useAssistant.getState().send(text.trim())) setText('')
  }

  return (
    <Page>
      <PageHeader title="Personal assistant" subtitle="A conversation away from getting things done. All AI runs on your computer."
        actions={<><Button icon={Settings2} onClick={() => setShowSettings(!showSettings)} aria-expanded={showSettings}>Voice & memory</Button>
          <Button icon={Plus} onClick={() => void useAssistant.getState().newConversation()} disabled={!s?.model_ready || busy}>New conversation</Button></>} />
      {!live && <Card className="mb-5 p-5 text-sm text-muted">Connect the local engine to use your assistant.</Card>}
      <div className="grid gap-5 xl:grid-cols-[minmax(0,1fr)_320px]">
        <div className="min-w-0 space-y-5">
          <Card className="relative overflow-hidden p-6">
            <div className="absolute -right-10 -top-12 h-60 w-60 rounded-full bg-brand-soft opacity-60 blur-3xl" aria-hidden />
            <div className="relative flex items-center gap-5">
              <AssistantFace />
              <div className="min-w-0 flex-1">
                <div className="mb-2 flex flex-wrap gap-2"><Badge tone="green">Local AI</Badge><Badge>English</Badge>{s?.testing && <Badge tone="amber">Microphone test · actions off</Badge>}</div>
                <h2 className="text-xl font-semibold tracking-tight" aria-live="polite">{s?.voice ? assistantState(s.state, s.muted) : 'Your computer, in conversation'}</h2>
                <p className="mt-1 text-[13px] text-muted">{s?.voice ? (s.state === 'armed' ? `Say “${s.settings.wake_phrase}”${s.settings.wake_phrase.toLowerCase() === 'hey orquis' ? ' (hey or-kiss)' : ''}, or choose Talk now.` : 'Speak naturally, and interrupt whenever you need.') : 'Talk things through, browse your tabs, or ask Orqis to work in an app.'}</p>
              </div>
            </div>
            <div className="relative mt-5 flex flex-wrap items-center gap-2">
              {s?.voice ? <><Button icon={Mic} variant="primary" disabled={s.muted || s.state === 'awaiting'} onClick={() => void useAssistant.getState().listenNow()}>Talk now</Button>
                <Button icon={s.muted ? Mic : MicOff} onClick={() => useAssistant.getState().mute()}>{s.muted ? 'Unmute' : 'Mute'}</Button>
                <Button icon={Square} onClick={() => void useAssistant.getState().interrupt()}>Stop action</Button>
                <Button icon={Power} onClick={() => void useAssistant.getState().stop()}>End session</Button></> :
                <Button variant="primary" icon={Mic} disabled={!live || !s?.runtime_ready || !s.model_ready || starting}
                  onClick={() => void useAssistant.getState().startVoice()}>{starting ? 'Starting local speech…' : 'Start listening'}</Button>}
              <span className="ml-1 text-xs text-faint">Ctrl + Shift + Space · Ctrl + Alt + Backspace to stop</span>
            </div>
            <div className="relative"><AssistantMicrophone /></div>
            {transcript && s?.voice && <p className="relative mt-4 rounded-xl bg-surface/70 px-3 py-2 text-sm" aria-live="polite">“{transcript}”</p>}
            {s?.error && <p role="alert" className="mt-3 text-sm text-danger">{s.error}</p>}
          </Card>
          {s && (!s.runtime_ready || !s.model_ready || !s.visual_ready || s.setup.state === 'running' || s.setup.state === 'error') && <Setup />}
          <Card className="flex min-h-[350px] flex-col">
            <div className="flex items-center justify-between border-b border-line px-5 py-3.5"><h2 className="text-sm font-semibold">Conversation</h2>
              <span className="text-xs text-muted">Saved on this device</span></div>
            <div className="max-h-[560px] flex-1 space-y-5 overflow-y-auto p-5">
              {!s?.messages.length && <div className="py-8 text-center"><Headphones className="mx-auto mb-3 h-7 w-7 text-brand" />
                <p className="text-sm font-medium">What would you like a hand with?</p><p className="mx-auto mt-2 max-w-sm text-[13px] text-muted">Try “Summarize my current browser tab,” “Open Notepad,” or “Remember that I prefer short answers.”</p></div>}
              {s?.messages.map(m => <div key={m.id} className={cn('max-w-[94%] rounded-xl px-4 py-3', m.role === 'user' ? 'ml-auto bg-brand-soft' : 'border border-line bg-surface-2/40')}>
                <div className="mb-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted">{m.role === 'user' ? 'You' : 'Orqis'}</div>
                {m.role === 'assistant' ? <div className="prose-chat whitespace-pre-wrap break-words text-[13.5px]">
                  <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.content || (m.status === 'streaming' ? 'Thinking…' : '')}</ReactMarkdown>
                </div> : <p className="whitespace-pre-wrap break-words text-[13.5px] leading-relaxed">{m.content}</p>}
                {!!m.tool_calls?.length && <ToolCalls calls={m.tool_calls} messageId={m.id} />}
                {m.error && <p className="mt-2 text-xs text-danger" role="alert">{m.error}</p>}
                {m.status === 'cancelled' && <p className="mt-2 text-xs text-muted">Stopped. Completed actions remain in the activity log.</p>}
              </div>)}<div ref={end} />
            </div>
            <form className="flex items-end gap-2 border-t border-line p-4" onSubmit={e => { e.preventDefault(); void send() }}>
              <textarea aria-label="Message your assistant" className={cn(inputCls, 'min-h-[44px] flex-1 resize-none')} rows={2} value={text}
                disabled={!s?.model_ready || s.testing} placeholder="Or type a request…" onChange={e => setText(e.target.value)}
                onKeyDown={e => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); void send() } }} />
              <Button type="submit" variant="primary" icon={ArrowUp} aria-label="Send request" disabled={!text.trim() || busy || !live || !s?.model_ready || s.testing} />
            </form>
          </Card>
          {showSettings && s && <VoiceSettings settings={s.settings} listening={s.voice} />}
          {showSettings && s && <Memories />}
        </div>
        <div className="space-y-5">
          <BrowserConnection />
          <Card className="p-5"><Monitor className="mb-3 h-5 w-5 text-brand-ink" /><h2 className="text-sm font-semibold">Across your desktop</h2>
            <p className="mt-2 text-[13px] leading-relaxed text-muted">Orqis reads Windows controls and can inspect screenshots when an app needs visual interaction. You can stop an action at any time.</p></Card>
          <Card className="p-5"><ShieldCheck className="mb-3 h-5 w-5 text-brand-ink" /><h2 className="text-sm font-semibold">You stay in control</h2>
            <p className="mt-2 text-[13px] leading-relaxed text-muted">Sending, buying, deleting, and unclear actions wait for your approval. Read the proposed action, then say “approve” or “cancel,” or use the buttons.</p>
            <p className="mt-3 text-xs text-faint">Microphone audio and screenshots are temporary. Conversation history and preferences stay local. Website actions use the internet.</p></Card>
        </div>
      </div>
    </Page>
  )
}

function Setup(): JSX.Element | null {
  const s = useAssistant(x => x.status)
  const [pending, setPending] = useState(false)
  if (!s) return null
  const running = s.setup.state === 'running'
  const setup = async (): Promise<void> => {
    setPending(true)
    try { await api('/api/assistant/setup', { method: 'POST' }); await useAssistant.getState().refresh() }
    catch (e) { useApp.getState().toast(String(e), 'error') } finally { setPending(false) }
  }
  return <Card className="p-5"><h2 className="text-sm font-semibold">Set up your local assistant</h2>
    <p className="mt-2 text-[13px] text-muted">Download the speech runtime, English voices, and vision model once (about 4 GB). No account or API key is needed.</p>
    {s.setup.stage && <p className={cn('mt-3 text-xs', s.setup.state === 'error' ? 'text-danger' : 'text-muted')} role="status">{s.setup.stage}</p>}
    {!!s.setup.total && <progress className="mt-3 w-full accent-brand" aria-label="Setup download" value={s.setup.received || 0} max={s.setup.total} />}
    <div className="mt-4 flex flex-wrap gap-2"><Button variant="primary" disabled={running || pending} onClick={() => void setup()}>{running ? 'Setting up…' : s.setup.state === 'error' ? 'Retry setup' : 'Set up assistant'}</Button>
      {running && <Button onClick={() => void api('/api/assistant/setup/cancel', { method: 'POST' }).then(() => useAssistant.getState().refresh())}>Cancel download</Button>}
      {s.runtime_ready && <Button icon={Mic} onClick={() => void useAssistant.getState().startVoice(true)}>Test microphone</Button>}</div>
  </Card>
}

function BrowserConnection(): JSX.Element {
  const browser = useAssistant(x => x.status?.browser)
  const [code, setCode] = useState('')
  const [expires, setExpires] = useState(0)
  const [now, setNow] = useState(Date.now())
  useEffect(() => { if (!code) return; const timer = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(timer) }, [code])
  const pair = async (): Promise<void> => {
    try { const result = await api<{ code: string; expires_in: number }>('/api/assistant/browser/pair', { method: 'POST' });
      setCode(result.code); setExpires(Date.now() + result.expires_in * 1000) }
    catch (e) { useApp.getState().toast(String(e), 'error') }
  }
  const reveal = async (): Promise<void> => {
    const path = await window.orqis?.assistant.extensionPath()
    if (path) await window.orqis?.openPath(path)
  }
  return <Card className="p-5"><div className="flex items-center gap-2"><Globe className="h-5 w-5 text-brand-ink" /><h2 className="flex-1 text-sm font-semibold">Your browser</h2>
    <Badge tone={browser?.connected ? 'green' : 'gray'}>{browser?.connected ? 'Connected' : 'Not connected'}</Badge></div>
    {browser?.connected ? <p className="mt-3 text-[13px] text-muted">Connected to {browser.name}. Your existing tabs and signed-in sessions are available.</p> : <>
      <p className="mt-3 text-[13px] leading-relaxed text-muted">Load the Orqis extension in Chrome or Edge, then pair it with this device.</p>
      <ol className="mt-3 list-decimal space-y-2 pl-4 text-xs leading-relaxed text-muted"><li>Open your browser’s Extensions page and enable Developer mode.</li>
        <li>Choose Load unpacked and select the extension folder.</li><li>Open the extension and enter a pairing code.</li></ol>
      <Button className="mt-3" size="sm" onClick={() => void reveal()}>Open extension folder</Button>
      <p className="mt-3 break-all text-[11px] text-faint">Engine: {BACKEND_URL}</p>
      {code && <div className="mt-3 rounded-xl bg-brand-soft p-3 text-center" role="status"><div className="font-mono text-2xl font-semibold tracking-[0.3em]">{expires > now ? code : 'Expired'}</div>
        <span className="text-xs text-muted">{expires > now ? `Expires in ${Math.ceil((expires-now)/1000)} seconds` : 'Generate a new code'}</span></div>}
      <Button className="mt-3" size="sm" onClick={() => void pair()}>Connect browser</Button></>}
    {browser?.paired && <Button className="mt-3" variant="ghost" size="sm" onClick={() => void api('/api/assistant/browser', { method: 'DELETE' }).then(() => useAssistant.getState().refresh())}>Revoke connection</Button>}
  </Card>
}

function VoiceSettings({ settings, listening }: { settings: AssistantSettings; listening: boolean }): JSX.Element {
  const [phrase, setPhrase] = useState(settings.wake_phrase)
  const [previewing, setPreviewing] = useState(false)
  const [inputs, setInputs] = useState<MediaDeviceInfo[]>([])
  const [input, setInput] = useState(assistantAudio.inputDevice)
  useEffect(() => {
    const refresh = (): void => { void assistantAudio.inputs().then(setInputs).catch(() => {}) }
    refresh()
    navigator.mediaDevices.addEventListener('devicechange', refresh)
    return () => navigator.mediaDevices.removeEventListener('devicechange', refresh)
  }, [listening])
  const update = useAssistant(x => x.update)
  const preview = async (): Promise<void> => {
    setPreviewing(true)
    try { const audio = await api<{ wav: string }>('/api/assistant/voice/preview', { method: 'POST' }); await assistantAudio.play(audio.wav) }
    catch (e) { useApp.getState().toast(String(e), 'error') } finally { setPreviewing(false) }
  }
  return <Card className="space-y-4 p-5"><h2 className="text-sm font-semibold">Voice settings</h2>
    <Field label="Microphone input" hint="End listening to choose another microphone. The input meter shows whether sound reaches Orqis.">
      <select className={inputCls} value={input} disabled={listening} onChange={e => { assistantAudio.inputDevice = e.target.value; setInput(e.target.value) }}>
        <option value="">Windows default microphone</option>
        {inputs.filter(device => device.deviceId && device.deviceId !== 'default').map((device, i) => <option key={device.deviceId} value={device.deviceId}>{device.label || `Microphone ${i + 1}`}</option>)}
      </select>
    </Field>
    <div className="grid gap-4 sm:grid-cols-2"><Field label="Wake phrase" hint="End listening before changing the wake phrase."><input className={inputCls} value={phrase} disabled={listening} onChange={e => setPhrase(e.target.value)}
      onBlur={() => { if (phrase !== settings.wake_phrase) void update({ wake_phrase: phrase }) }} /></Field>
      <Field label="Voice"><select className={inputCls} value={settings.voice} disabled={listening} onChange={e => void update({ voice: Number(e.target.value) })}>
        <option value={3}>Heart · American English</option><option value={2}>Bella · American English</option><option value={9}>Sarah · American English</option>
        <option value={16}>Michael · American English</option><option value={21}>Emma · British English</option><option value={26}>George · British English</option></select></Field>
      <Field label="Speaking speed"><input className="w-full accent-brand" type="range" min="0.7" max="1.4" step="0.1" value={settings.speed} disabled={listening} onChange={e => void update({ speed: Number(e.target.value) })} /></Field>
      <Field label="Wake sensitivity" hint="A higher threshold reduces false activations."><input className="w-full accent-brand" type="range" min="0.1" max="0.9" step="0.05" value={settings.wake_threshold} disabled={listening} onChange={e => void update({ wake_threshold: Number(e.target.value) })} /></Field></div>
    <div className="flex gap-2"><Button icon={Volume2} disabled={previewing || listening} onClick={() => void preview()}>{previewing ? 'Preparing voice…' : 'Preview voice'}</Button>
      <Button icon={Mic} disabled={listening} onClick={() => void useAssistant.getState().startVoice(true)}>Test microphone</Button></div>
  </Card>
}

function Memories(): JSX.Element {
  const s = useAssistant(x => x.status)
  return <Card className="p-5"><div className="flex items-center gap-4"><div className="flex-1"><h2 className="text-sm font-semibold">Personal memory</h2>
    <p className="mt-1 text-xs text-muted">Learn preferences from what you say. You can correct or forget them here.</p></div>
    <Toggle label="Automatically learn preferences" checked={s?.settings.auto_memory || false} onChange={value => void useAssistant.getState().update({ auto_memory: value })} /></div>
    <div className="mt-4 space-y-3">{s?.memories.map(memory => <MemoryRow key={memory.key + memory.updated_at} memory={memory} />)}
      {!s?.memories.length && <p className="py-3 text-[13px] text-muted">No saved preferences yet.</p>}</div>
    {!!s?.memories.length && <Button className="mt-3" variant="ghost" size="sm" onClick={() => void api('/api/assistant/memories', { method: 'DELETE' }).then(() => useAssistant.getState().refresh())}>Forget all preferences</Button>}
    <p className="mt-4 text-[11px] text-faint">Preferences include their source conversation. Deleting that conversation also deletes its learned preferences. Past messages are never scanned again after you forget a preference.</p>
  </Card>
}

function MemoryRow({ memory }: { memory: Memory }): JSX.Element {
  const [text, setText] = useState(memory.text)
  const change = async (remove: boolean): Promise<void> => {
    try { await api(`/api/assistant/memories/${encodeURIComponent(memory.key)}`, { method: remove ? 'DELETE' : 'PUT',
      body: remove ? undefined : JSON.stringify({ text }) }); await useAssistant.getState().refresh() }
    catch (e) { useApp.getState().toast(String(e), 'error') }
  }
  return <div className="flex items-center gap-2"><input aria-label={`Preference ${memory.key}`} className={cn(inputCls, 'flex-1')} maxLength={300} value={text} onChange={e => setText(e.target.value)} />
    <Button icon={Check} aria-label="Save correction" disabled={text === memory.text || !text.trim()} onClick={() => void change(false)} />
    <Button icon={Trash2} aria-label="Forget preference" onClick={() => void change(true)} /></div>
}
