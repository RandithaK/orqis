import { useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from 'react'
import {
  Brain,
  ChartColumn,
  Check,
  ChevronDown,
  Code2,
  FileText,
  FolderClosed,
  Info,
  PenLine,
  Search,
  ShieldCheck,
  X,
  type LucideIcon
} from 'lucide-react'
import type { StepIcon } from '@/data/types'
import { cn } from '@/lib/util'

export function Card({ className, children }: { className?: string; children: ReactNode }): JSX.Element {
  return <div className={cn('rounded-2xl border border-line bg-surface shadow-card', className)}>{children}</div>
}

export function CardHeader({
  icon: Icon,
  title,
  subtitle,
  action,
  className
}: {
  icon?: LucideIcon
  title: ReactNode
  subtitle?: ReactNode
  action?: ReactNode
  className?: string
}): JSX.Element {
  return (
    <div className={cn('flex items-center gap-3 px-5 pt-4', className)}>
      {Icon && <Icon className="h-[18px] w-[18px] text-ink" strokeWidth={1.8} />}
      <div className="min-w-0 flex-1">
        <h3 className="truncate text-[15px] font-semibold tracking-[-0.01em]">{title}</h3>
        {subtitle && <p className="truncate text-[12.5px] text-muted">{subtitle}</p>}
      </div>
      {action}
    </div>
  )
}

type Variant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'soft'

export function Button({
  variant = 'secondary',
  size = 'md',
  icon: Icon,
  iconOnly = false,
  className,
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant; size?: 'sm' | 'md' | 'lg'; icon?: LucideIcon; iconOnly?: boolean }): JSX.Element {
  const variants: Record<Variant, string> = {
    primary: 'bg-brand text-on-brand hover:bg-brand-strong border border-transparent shadow-sm',
    secondary: 'bg-surface text-ink border border-line hover:bg-surface-2',
    ghost: 'text-muted hover:text-ink hover:bg-surface-2 border border-transparent',
    danger: 'bg-surface text-danger border border-line hover:bg-danger-soft',
    soft: 'bg-brand-soft text-brand-ink border border-transparent hover:brightness-95'
  }
  const sizes = iconOnly
    ? { sm: 'h-8 w-8 rounded-lg', md: 'h-9 w-9 rounded-xl', lg: 'h-10 w-10 xl:h-11 xl:w-11 rounded-xl' }
    : { sm: 'h-8 px-2.5 text-[12.5px] gap-1.5 rounded-lg', md: 'h-9 px-3.5 text-[13px] gap-2 rounded-xl', lg: 'h-10 px-4 xl:h-11 xl:px-5 text-[14px] gap-2 rounded-xl' }
  return (
    <button
      className={cn(
        'inline-flex shrink-0 select-none items-center justify-center font-medium transition-colors disabled:pointer-events-none disabled:opacity-45',
        variants[variant],
        sizes[size],
        className
      )}
      {...rest}
    >
      {Icon && <Icon className={size === 'lg' ? 'h-[18px] w-[18px]' : 'h-4 w-4'} strokeWidth={2} />}
      {children}
    </button>
  )
}

export function IconButton({ icon: Icon, label, className, ...rest }: ButtonHTMLAttributes<HTMLButtonElement> & { icon: LucideIcon; label: string }): JSX.Element {
  return (
    <button
      aria-label={label}
      title={label}
      className={cn('inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted transition-colors hover:bg-surface-2 hover:text-ink disabled:opacity-40', className)}
      {...rest}
    >
      <Icon className="h-[17px] w-[17px]" strokeWidth={1.9} />
    </button>
  )
}

export type Tone = 'green' | 'gray' | 'blue' | 'amber' | 'red' | 'outline'

export function Badge({ tone = 'gray', children, icon: Icon, className }: { tone?: Tone; children: ReactNode; icon?: LucideIcon; className?: string }): JSX.Element {
  const tones: Record<Tone, string> = {
    green: 'bg-brand-soft text-brand-ink',
    gray: 'bg-surface-2 text-muted',
    blue: 'bg-info-soft text-info',
    amber: 'bg-warn-soft text-warn',
    red: 'bg-danger-soft text-danger',
    outline: 'border border-line text-muted'
  }
  return (
    <span className={cn('inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 py-[3px] text-[12px] font-medium', tones[tone], className)}>
      {Icon && <Icon className="h-3.5 w-3.5" strokeWidth={2} />}
      {children}
    </span>
  )
}

export function Progress({ value, tone = 'brand', className }: { value: number; tone?: 'brand' | 'light' | 'warn' | 'danger'; className?: string }): JSX.Element {
  const tones = { brand: 'bg-brand', light: 'bg-brand/60', warn: 'bg-warn', danger: 'bg-danger' }
  return (
    <div className={cn('h-2 w-full overflow-hidden rounded-full bg-surface-3', className)} role="progressbar" aria-valuenow={Math.round(value)} aria-valuemin={0} aria-valuemax={100}>
      <div className={cn('h-full rounded-full transition-[width] duration-500 ease-out', tones[tone])} style={{ width: `${Math.max(0, Math.min(100, value))}%` }} />
    </div>
  )
}

export function Toggle({ checked, onChange, label, disabled }: { checked: boolean; onChange: (v: boolean) => void; label?: string; disabled?: boolean }): JSX.Element {
  return (
    <button
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn('relative h-[22px] w-[38px] shrink-0 rounded-full transition-colors disabled:opacity-40', checked ? 'bg-brand' : 'bg-surface-3 ring-1 ring-inset ring-line')}
    >
      <span className={cn('absolute top-[3px] h-4 w-4 rounded-full bg-white shadow transition-[left]', checked ? 'left-[19px]' : 'left-[3px]')} />
    </button>
  )
}

export function Tabs<T extends string>({
  tabs,
  value,
  onChange,
  className
}: {
  tabs: { id: T; label: ReactNode }[]
  value: T
  onChange: (v: T) => void
  className?: string
}): JSX.Element {
  return (
    <div className={cn('flex border-b border-line', className)} role="tablist">
      {tabs.map((t) => (
        <button
          key={t.id}
          role="tab"
          aria-selected={value === t.id}
          onClick={() => onChange(t.id)}
          className={cn(
            '-mb-px flex-1 border-b-2 px-3 pb-2.5 pt-1 text-[13.5px] font-medium transition-colors',
            value === t.id ? 'border-brand text-brand-ink' : 'border-transparent text-muted hover:text-ink'
          )}
        >
          {t.label}
        </button>
      ))}
    </div>
  )
}

export function Segmented<T extends string>({
  options,
  value,
  onChange,
  size = 'md'
}: {
  options: { id: T; label: ReactNode; icon?: LucideIcon }[]
  value: T
  onChange: (v: T) => void
  size?: 'sm' | 'md'
}): JSX.Element {
  return (
    <div className="inline-flex rounded-xl bg-surface-2 p-1">
      {options.map((o) => (
        <button
          key={o.id}
          onClick={() => onChange(o.id)}
          aria-pressed={value === o.id}
          className={cn(
            'inline-flex items-center gap-1.5 rounded-lg font-medium transition-colors',
            size === 'sm' ? 'px-2.5 py-1 text-[12px]' : 'px-3 py-1.5 text-[13px]',
            value === o.id ? 'bg-surface text-ink shadow-card' : 'text-muted hover:text-ink'
          )}
        >
          {o.icon && <o.icon className="h-3.5 w-3.5" />}
          {o.label}
        </button>
      ))}
    </div>
  )
}

export function PageHeader({ title, subtitle, actions }: { title: string; subtitle?: string; actions?: ReactNode }): JSX.Element {
  return (
    <div className="mb-6 flex items-center justify-between gap-4">
      <div className="flex min-w-0 items-center gap-2">
        <h1 className="truncate text-[22px] font-semibold tracking-[-0.02em]">{title}</h1>
        {/* The description stays one hover away instead of a paragraph under every title. */}
        {subtitle && (
          <span title={subtitle} aria-label={subtitle} className="cursor-help text-faint hover:text-muted">
            <Info className="h-4 w-4" />
          </span>
        )}
      </div>
      {actions && <div className="flex items-center gap-2">{actions}</div>}
    </div>
  )
}

export function Page({ children, className }: { children: ReactNode; className?: string }): JSX.Element {
  return (
    <div className="h-full overflow-y-auto">
      <div className={cn('mx-auto max-w-[1280px] px-8 pb-10 pt-2', className)}>{children}</div>
    </div>
  )
}

export function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }): JSX.Element {
  return (
    <label className="block">
      <span className="mb-1.5 block text-[12.5px] font-medium text-ink">{label}</span>
      {children}
      {hint && <span className="mt-1 block text-[12px] text-muted">{hint}</span>}
    </label>
  )
}

/** Like Field, for a group of controls (checkboxes, chips): a fieldset, so clicking the heading doesn't
 *  activate the first control the way a wrapping <label> would. */
export function FieldGroup({ label, hint, children }: { label: string; hint?: string; children: ReactNode }): JSX.Element {
  return (
    <fieldset className="block min-w-0">
      <legend className="mb-1.5 block text-[12.5px] font-medium text-ink">{label}</legend>
      {children}
      {hint && <span className="mt-1 block text-[12px] text-muted">{hint}</span>}
    </fieldset>
  )
}

export const inputCls =
  'w-full rounded-xl border border-line bg-surface px-3 py-2 text-[13px] text-ink placeholder:text-faint focus:border-brand/60 focus:outline-none focus:ring-2 focus:ring-brand/15'

export function Modal({ open, onClose, title, children, width = 560 }: { open: boolean; onClose: () => void; title: ReactNode; children: ReactNode; width?: number }): JSX.Element | null {
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') onClose()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, onClose])
  if (!open) return null
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-6 backdrop-blur-[2px]" onMouseDown={onClose}>
      <div
        role="dialog"
        aria-modal="true"
        className="flex max-h-full w-full animate-fade-in flex-col overflow-hidden rounded-2xl border border-line bg-surface shadow-pop"
        style={{ maxWidth: width }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-line px-5 py-3.5">
          <h2 className="text-[15px] font-semibold">{title}</h2>
          <IconButton icon={X} label="Close" onClick={onClose} />
        </div>
        <div className="overflow-y-auto">{children}</div>
      </div>
    </div>
  )
}

/** A popover menu anchored to its trigger. Closes on outside click, Escape, or when an item calls close(). */
export function Dropdown({
  trigger,
  children,
  side = 'bottom',
  align = 'start',
  width = 220,
  disabled,
  title,
  label,
  triggerClassName
}: {
  trigger: ReactNode
  children: (close: () => void) => ReactNode
  side?: 'top' | 'bottom'
  align?: 'start' | 'end'
  width?: number
  disabled?: boolean
  title?: string
  label?: string
  triggerClassName?: string
}): JSX.Element {
  const [open, setOpen] = useState(false)
  const root = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent): void => {
      if (!root.current?.contains(e.target as Node)) setOpen(false)
    }
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [open])
  return (
    <div ref={root} className="relative">
      <button
        type="button"
        disabled={disabled}
        title={title}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className={cn(
          'inline-flex h-8 items-center gap-1.5 rounded-lg px-2 text-[12.5px] font-medium text-muted transition-colors hover:bg-surface-2 hover:text-ink disabled:pointer-events-none disabled:opacity-50',
          open && 'bg-surface-2 text-ink',
          triggerClassName
        )}
      >
        {trigger}
      </button>
      {open && (
        <div
          role="menu"
          style={{ width }}
          className={cn(
            'absolute z-40 max-h-[340px] animate-fade-in overflow-y-auto rounded-xl border border-line bg-surface p-1 shadow-pop',
            side === 'top' ? 'bottom-full mb-1.5' : 'top-full mt-1.5',
            align === 'end' ? 'right-0' : 'left-0'
          )}
        >
          {children(() => setOpen(false))}
        </div>
      )}
    </div>
  )
}

export function MenuItem({
  icon: Icon,
  children,
  hint,
  checked,
  onClick,
  disabled
}: {
  icon?: LucideIcon
  children: ReactNode
  hint?: ReactNode
  checked?: boolean
  onClick: () => void
  disabled?: boolean
}): JSX.Element {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      onClick={onClick}
      className="flex w-full items-start gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-[13px] text-ink transition-colors hover:bg-surface-2 disabled:pointer-events-none disabled:opacity-45"
    >
      {Icon && <Icon className="mt-[2px] h-4 w-4 shrink-0 text-muted" strokeWidth={1.9} />}
      <span className="min-w-0 flex-1">
        <span className="block truncate">{children}</span>
        {hint && <span className="block text-[11.5px] leading-snug text-muted">{hint}</span>}
      </span>
      {checked !== undefined && <Check className={cn('mt-[2px] h-4 w-4 shrink-0 text-brand', !checked && 'invisible')} />}
    </button>
  )
}

export function MenuSeparator(): JSX.Element {
  return <div className="-mx-1 my-1 border-t border-line" />
}

export function MenuLabel({ children }: { children: ReactNode }): JSX.Element {
  return <div className="px-2.5 pb-1 pt-1.5 text-[11px] font-medium uppercase tracking-wider text-faint">{children}</div>
}

/** A compact select built on Dropdown: shows the current choice with a chevron. */
export function Select<T extends string>({
  value,
  options,
  onChange,
  icon: Icon,
  side = 'top',
  align = 'start',
  width = 220,
  disabled,
  title,
  label
}: {
  value: T
  options: { id: T; label: string; hint?: string; icon?: LucideIcon }[]
  onChange: (v: T) => void
  icon?: LucideIcon
  side?: 'top' | 'bottom'
  align?: 'start' | 'end'
  width?: number
  disabled?: boolean
  title?: string
  label?: string
}): JSX.Element {
  const current = options.find((o) => o.id === value)
  const CurrentIcon = current?.icon ?? Icon
  return (
    <Dropdown
      side={side}
      align={align}
      width={width}
      disabled={disabled}
      title={title}
      label={label}
      trigger={
        <>
          {CurrentIcon && <CurrentIcon className="h-3.5 w-3.5" />}
          <span className="max-w-[160px] truncate">{current?.label ?? '—'}</span>
          <ChevronDown className="h-3 w-3 opacity-60" />
        </>
      }
    >
      {(close) =>
        options.map((o) => (
          <MenuItem
            key={o.id}
            icon={o.icon}
            hint={o.hint}
            checked={o.id === value}
            onClick={() => {
              onChange(o.id)
              close()
            }}
          >
            {o.label}
          </MenuItem>
        ))
      }
    </Dropdown>
  )
}

export const STEP_ICONS: Record<StepIcon, LucideIcon> = {
  folder: FolderClosed,
  chart: ChartColumn,
  code: Code2,
  shield: ShieldCheck,
  file: FileText,
  search: Search,
  brain: Brain,
  pen: PenLine
}

export function IconTile({ icon: Icon, active, className }: { icon: LucideIcon; active?: boolean; className?: string }): JSX.Element {
  return (
    <span
      className={cn(
        'flex h-10 w-10 shrink-0 items-center justify-center rounded-full border',
        active ? 'border-brand/30 bg-brand-soft text-brand-ink' : 'border-line bg-surface text-ink',
        className
      )}
    >
      <Icon className="h-[18px] w-[18px]" strokeWidth={1.8} />
    </span>
  )
}

export function Empty({ icon: Icon, title, hint, action }: { icon: LucideIcon; title: string; hint?: string; action?: ReactNode }): JSX.Element {
  return (
    <div className="flex flex-col items-center justify-center px-6 py-12 text-center">
      <span className="mb-3 flex h-11 w-11 items-center justify-center rounded-2xl bg-surface-2 text-muted">
        <Icon className="h-5 w-5" />
      </span>
      <p className="font-medium">{title}</p>
      {hint && <p className="mt-1 max-w-sm text-[12.5px] text-muted">{hint}</p>}
      {action && <div className="mt-4">{action}</div>}
    </div>
  )
}
