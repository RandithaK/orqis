import markUrl from '@brand/orqis-mark.svg'
import { cn } from '@/lib/util'

/** A shared SVG mask follows the current theme's brand color. */
export function Logo({ className }: { className?: string }): JSX.Element {
  const mask = `url("${markUrl}") center / contain no-repeat`
  return (
    <span
      aria-hidden
      className={cn('inline-block shrink-0 bg-brand', className)}
      style={{ mask, WebkitMask: mask }}
    />
  )
}
