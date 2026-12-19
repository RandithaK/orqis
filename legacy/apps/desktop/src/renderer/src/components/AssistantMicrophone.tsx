import { useEffect, useState } from 'react'
import { useAssistant } from '@/store/assistant'

export function AssistantMicrophone(): JSX.Element | null {
  const microphone = useAssistant(s => s.microphone)
  const voice = useAssistant(s => s.status?.voice)
  const muted = useAssistant(s => s.status?.muted)
  const [now, setNow] = useState(Date.now())
  useEffect(() => {
    if (!voice) return
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [voice])
  if (!voice) return null
  const receiving = !!microphone?.last_frame_at && now - microphone.last_frame_at * 1000 < 2500
  const heard = !!microphone?.last_sound_at && now - microphone.last_sound_at * 1000 < 5000
  const label = muted ? 'Microphone muted' : !receiving ? 'Waiting for microphone audio' : heard ? 'Receiving microphone audio' : 'No sound detected. Check your microphone input.'
  const level = receiving && !muted ? Math.min(100, (microphone?.level || 0) * 800) : 0
  return <div className="mt-3 text-xs text-muted">
    <div className="mb-1.5 flex items-center gap-2"><span className="min-w-0 flex-1 truncate" title={microphone?.label}>{microphone?.label || 'Microphone'}</span></div>
    <div role="meter" aria-label="Microphone input level" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(level)} className="h-1.5 overflow-hidden rounded-full bg-line">
      <div className="h-full rounded-full bg-brand transition-[width] duration-150" style={{ width: `${level}%` }} />
    </div>
    <p className="mt-1.5" aria-live="polite">{label}</p>
  </div>
}
