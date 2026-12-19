import { Check, Hand, Loader2, Minus, X } from 'lucide-react'
import type { StepStatus } from '@/data/types'
import { cn } from '@/lib/util'

/** Circular step status marker used in the plan and the live workflow list. */
export function StepStatusMark({ status, progress = 0, size = 22 }: { status: StepStatus; progress?: number; size?: number }): JSX.Element {
  const box = { width: size, height: size }
  if (status === 'done')
    return (
      <span className="flex shrink-0 items-center justify-center rounded-full bg-brand text-on-brand" style={box} aria-label="Completed">
        <Check className="h-[60%] w-[60%]" strokeWidth={3} />
      </span>
    )
  if (status === 'loading')
    return (
      <span className="flex shrink-0 items-center justify-center text-brand" style={box} aria-label="Loading model">
        <Loader2 className="h-full w-full animate-spin" strokeWidth={2.2} />
      </span>
    )
  if (status === 'awaiting')
    return (
      <span className="flex shrink-0 items-center justify-center rounded-full bg-warn-soft text-warn ring-2 ring-warn/50" style={box} aria-label="Waiting for approval">
        <Hand className="h-[55%] w-[55%]" strokeWidth={2.2} />
      </span>
    )
  if (status === 'failed')
    return (
      <span className="flex shrink-0 items-center justify-center rounded-full bg-danger text-white" style={box} aria-label="Failed">
        <X className="h-[60%] w-[60%]" strokeWidth={3} />
      </span>
    )
  if (status === 'skipped')
    return (
      <span className="flex shrink-0 items-center justify-center rounded-full border-2 border-line bg-surface-2 text-faint" style={box} aria-label="Skipped">
        <Minus className="h-[55%] w-[55%]" strokeWidth={3} />
      </span>
    )
  if (status === 'cancelled')
    return (
      <span className="flex shrink-0 items-center justify-center rounded-full bg-danger-soft text-danger" style={box} aria-label="Cancelled">
        <X className="h-[60%] w-[60%]" strokeWidth={2.6} />
      </span>
    )
  if (status === 'running') {
    const r = size / 2 - 2
    const c = 2 * Math.PI * r
    return (
      <svg width={size} height={size} className="shrink-0 -rotate-90" aria-label={`Running, ${Math.round(progress)}%`}>
        <circle cx={size / 2} cy={size / 2} r={r} fill="none" stroke="rgb(var(--brand) / 0.25)" strokeWidth={2.5} />
        <circle
          cx={size / 2}
          cy={size / 2}
          r={r}
          fill="none"
          stroke="rgb(var(--brand))"
          strokeWidth={2.5}
          strokeLinecap="round"
          strokeDasharray={c}
          strokeDashoffset={c * (1 - Math.max(0.06, progress / 100))}
          className="transition-[stroke-dashoffset] duration-300"
        />
      </svg>
    )
  }
  return <span className={cn('shrink-0 rounded-full border-2 border-line bg-surface')} style={box} aria-label="Pending" />
}
