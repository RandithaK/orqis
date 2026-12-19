import { useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { cn } from '@/lib/util'

export function useWidth<T extends HTMLElement>(): [React.RefObject<T>, number] {
  const ref = useRef<T>(null)
  const [w, setW] = useState(0)
  useLayoutEffect(() => {
    if (!ref.current) return
    const ro = new ResizeObserver(([e]) => setW(e.contentRect.width))
    ro.observe(ref.current)
    return () => ro.disconnect()
  }, [])
  return [ref, w]
}

function Tooltip({ x, y, children, width }: { x: number; y: number; children: ReactNode; width: number }): JSX.Element {
  const left = Math.min(Math.max(x + 12, 0), width - 150)
  return (
    <div
      className="pointer-events-none absolute z-10 min-w-[120px] rounded-lg border border-line bg-surface px-2.5 py-1.5 text-[12px] shadow-pop"
      style={{ left, top: Math.max(0, y - 10) }}
    >
      {children}
    </div>
  )
}

/** Single-series live line chart with crosshair tooltip. Values are oldest → newest. */
export function LineChart({
  values,
  max,
  height = 120,
  unit = '',
  digits = 0,
  secondsPerPoint = 1,
  label
}: {
  values: number[]
  max: number
  height?: number
  unit?: string
  digits?: number
  secondsPerPoint?: number
  label: string
}): JSX.Element {
  const [ref, width] = useWidth<HTMLDivElement>()
  const [hover, setHover] = useState<number | null>(null)
  const padL = 34
  const padB = 18
  const padT = 6
  const w = Math.max(0, width - padL)
  const h = height - padB - padT
  const n = values.length
  const xAt = (i: number): number => padL + (n <= 1 ? 0 : (i / (n - 1)) * w)
  const yAt = (v: number): number => padT + h - (Math.min(v, max) / max) * h
  const path = values.map((v, i) => `${i ? 'L' : 'M'}${xAt(i).toFixed(1)},${yAt(v).toFixed(1)}`).join('')
  const area = n ? `${path}L${xAt(n - 1)},${padT + h}L${xAt(0)},${padT + h}Z` : ''
  const ticks = [0, 0.5, 1].map((f) => f * max)
  const span = (n - 1) * secondsPerPoint

  const onMove = (e: React.PointerEvent<SVGSVGElement>): void => {
    const rect = e.currentTarget.getBoundingClientRect()
    const x = e.clientX - rect.left - padL
    if (x < 0 || w <= 0) return setHover(null)
    setHover(Math.round((x / w) * (n - 1)))
  }

  return (
    <div ref={ref} className="relative w-full" style={{ height }}>
      {width > 0 && (
        <svg width={width} height={height} onPointerMove={onMove} onPointerLeave={() => setHover(null)} role="img" aria-label={`${label}, last ${span} seconds`}>
          {ticks.map((t) => (
            <g key={t}>
              <line x1={padL} x2={width} y1={yAt(t)} y2={yAt(t)} stroke={t === 0 ? 'var(--axis)' : 'var(--grid)'} strokeWidth={1} />
              <text x={padL - 6} y={yAt(t) + 3.5} textAnchor="end" className="tabular fill-faint text-[10px]">
                {t % 1 === 0 ? t : t.toFixed(1)}
              </text>
            </g>
          ))}
          <text x={padL} y={height - 4} className="fill-faint text-[10px]">
            −{span}s
          </text>
          <text x={width} y={height - 4} textAnchor="end" className="fill-faint text-[10px]">
            now
          </text>
          <path d={area} fill="rgb(var(--brand))" opacity={0.08} />
          <path d={path} fill="none" stroke="rgb(var(--brand))" strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" />
          {hover !== null && hover >= 0 && hover < n && (
            <>
              <line x1={xAt(hover)} x2={xAt(hover)} y1={padT} y2={padT + h} stroke="var(--axis)" strokeWidth={1} />
              <circle cx={xAt(hover)} cy={yAt(values[hover])} r={4} fill="rgb(var(--brand))" stroke="rgb(var(--surface))" strokeWidth={2} />
            </>
          )}
        </svg>
      )}
      {hover !== null && hover >= 0 && hover < n && (
        <Tooltip x={xAt(hover)} y={yAt(values[hover])} width={width}>
          <div className="tabular font-semibold text-ink">
            {values[hover].toFixed(digits)}
            {unit}
          </div>
          <div className="text-muted">
            {label} · {hover === n - 1 ? 'now' : `${(n - 1 - hover) * secondsPerPoint}s ago`}
          </div>
        </Tooltip>
      )}
    </div>
  )
}

/** Single-series vertical bar chart with per-bar hover. */
export function BarChart({ data, height = 220, unit = '', label }: { data: { label: string; value: number }[]; height?: number; unit?: string; label: string }): JSX.Element {
  const [ref, width] = useWidth<HTMLDivElement>()
  const [hover, setHover] = useState<number | null>(null)
  const padL = 36
  const padB = 22
  const padT = 10
  const max = Math.ceil(Math.max(...data.map((d) => d.value)) / 50) * 50
  const h = height - padB - padT
  const slot = data.length ? (width - padL) / data.length : 0
  const barW = Math.min(36, slot * 0.6)
  const yAt = (v: number): number => padT + h - (v / max) * h
  const top = data.reduce((best, d, i) => (d.value > data[best].value ? i : best), 0)

  return (
    <div ref={ref} className="relative w-full" style={{ height }}>
      {width > 0 && (
        <svg width={width} height={height} role="img" aria-label={label}>
          {[0, 0.5, 1].map((f) => (
            <g key={f}>
              <line x1={padL} x2={width} y1={yAt(f * max)} y2={yAt(f * max)} stroke={f === 0 ? 'var(--axis)' : 'var(--grid)'} />
              <text x={padL - 6} y={yAt(f * max) + 3.5} textAnchor="end" className="tabular fill-faint text-[10px]">
                {f * max}
              </text>
            </g>
          ))}
          {data.map((d, i) => {
            const x = padL + slot * i + (slot - barW) / 2
            const y = yAt(d.value)
            const bh = padT + h - y
            const r = Math.min(4, bh)
            return (
              <g key={d.label} onPointerEnter={() => setHover(i)} onPointerLeave={() => setHover(null)}>
                <rect x={padL + slot * i} y={padT} width={slot} height={h} fill="transparent" />
                <path
                  d={`M${x},${padT + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + barW - r}Q${x + barW},${y} ${x + barW},${y + r}V${padT + h}Z`}
                  fill="rgb(var(--brand))"
                  opacity={hover === null || hover === i ? 1 : 0.55}
                />
                <text x={x + barW / 2} y={height - 6} textAnchor="middle" className="fill-muted text-[10.5px]">
                  {d.label}
                </text>
                {i === top && (
                  <text x={x + barW / 2} y={y - 5} textAnchor="middle" className="tabular fill-ink text-[10.5px] font-medium">
                    {d.value}
                    {unit}
                  </text>
                )}
              </g>
            )
          })}
        </svg>
      )}
      {hover !== null && (
        <Tooltip x={padL + slot * hover + slot / 2} y={yAt(data[hover].value)} width={width}>
          <div className="tabular font-semibold text-ink">
            {data[hover].value}
            {unit}
          </div>
          <div className="text-muted">{data[hover].label}</div>
        </Tooltip>
      )}
    </div>
  )
}

export interface ScatterSeries {
  name: string
  color: string
  points: { x: number; y: number; label: string }[]
}

/** Scatter plot (max 3 series — all-pairs validated palette slots 1–3). */
export function ScatterChart({
  series,
  xLabel,
  yLabel,
  height = 280,
  xUnit = '',
  yUnit = ''
}: {
  series: ScatterSeries[]
  xLabel: string
  yLabel: string
  height?: number
  xUnit?: string
  yUnit?: string
}): JSX.Element {
  const [ref, width] = useWidth<HTMLDivElement>()
  const [hover, setHover] = useState<{ s: number; p: number } | null>(null)
  const padL = 44
  const padB = 34
  const padT = 10
  const padR = 112 // room for direct series labels to the right of the last point
  const all = series.flatMap((s) => s.points)
  const xMax = Math.ceil(Math.max(...all.map((p) => p.x)) * 1.1)
  const yMin = Math.floor(Math.min(...all.map((p) => p.y)) / 10) * 10
  const yMax = 100
  const w = width - padL - padR
  const h = height - padB - padT
  const xAt = (v: number): number => padL + (v / xMax) * w
  const yAt = (v: number): number => padT + h - ((v - yMin) / (yMax - yMin)) * h
  const yTicks = [yMin, (yMin + yMax) / 2, yMax]
  const xTicks = [0, xMax / 2, xMax]
  const hp = hover ? series[hover.s].points[hover.p] : null

  return (
    <div>
      <div className="mb-2 flex flex-wrap gap-4 text-[12px] text-muted">
        {series.map((s) => (
          <span key={s.name} className="inline-flex items-center gap-1.5">
            <span className="h-2.5 w-2.5 rounded-full" style={{ background: s.color }} />
            {s.name}
          </span>
        ))}
      </div>
      <div ref={ref} className="relative w-full" style={{ height }}>
        {width > 0 && (
          <svg width={width} height={height} role="img" aria-label={`${yLabel} versus ${xLabel}`}>
            {yTicks.map((t) => (
              <g key={t}>
                <line x1={padL} x2={width - padR} y1={yAt(t)} y2={yAt(t)} stroke={t === yMin ? 'var(--axis)' : 'var(--grid)'} />
                <text x={padL - 6} y={yAt(t) + 3.5} textAnchor="end" className="tabular fill-faint text-[10px]">
                  {t}
                  {yUnit}
                </text>
              </g>
            ))}
            {xTicks.map((t) => (
              <text key={t} x={xAt(t)} y={padT + h + 14} textAnchor="middle" className="tabular fill-faint text-[10px]">
                {t.toFixed(t % 1 ? 1 : 0)}
                {xUnit}
              </text>
            ))}
            <text x={padL + w / 2} y={height - 2} textAnchor="middle" className="fill-muted text-[11px]">
              {xLabel}
            </text>
            <text x={12} y={padT + h / 2} textAnchor="middle" transform={`rotate(-90 12 ${padT + h / 2})`} className="fill-muted text-[11px]">
              {yLabel}
            </text>
            {series.map((s, si) =>
              s.points.map((p, pi) => (
                <circle
                  key={`${si}-${pi}`}
                  cx={xAt(p.x)}
                  cy={yAt(p.y)}
                  r={hover?.s === si && hover.p === pi ? 7 : 5}
                  fill={s.color}
                  stroke="rgb(var(--surface))"
                  strokeWidth={2}
                  opacity={hover && hover.s !== si ? 0.35 : 1}
                  onPointerEnter={() => setHover({ s: si, p: pi })}
                  onPointerLeave={() => setHover(null)}
                  className="cursor-default"
                />
              ))
            )}
            {series.map((s) => {
              const last = s.points.reduce((a, b) => (b.x > a.x ? b : a), s.points[0])
              return (
                <text key={s.name} x={xAt(last.x) + 10} y={yAt(last.y) + 4} className="fill-ink text-[10.5px] font-medium">
                  {s.name}
                </text>
              )
            })}
          </svg>
        )}
        {hp && hover && (
          <Tooltip x={xAt(hp.x)} y={yAt(hp.y)} width={width}>
            <div className="tabular font-semibold text-ink">
              {hp.y}
              {yUnit} · {hp.x}
              {xUnit}
            </div>
            <div className="text-muted">
              {series[hover.s].name} · {hp.label}
            </div>
          </Tooltip>
        )}
      </div>
    </div>
  )
}

/** Horizontal stacked bar for a budget, with 2px surface gaps between segments. */
export function StackedBar({
  segments,
  total,
  unit = ' GB',
  className,
  showFree = true
}: {
  segments: { name: string; value: number; color: string }[]
  total: number
  unit?: string
  className?: string
  showFree?: boolean
}): JSX.Element {
  const [hover, setHover] = useState<number | null>(null)
  const used = segments.reduce((s, x) => s + x.value, 0)
  return (
    <div className={className}>
      <div className="flex h-7 w-full gap-[2px] overflow-hidden rounded-lg bg-surface-3">
        {segments.map((s, i) => (
          <div
            key={s.name}
            className="relative h-full transition-[width] duration-500 first:rounded-l-lg"
            style={{ width: `${(s.value / total) * 100}%`, background: s.color, opacity: hover === null || hover === i ? 1 : 0.6 }}
            onPointerEnter={() => setHover(i)}
            onPointerLeave={() => setHover(null)}
            title={`${s.name}: ${s.value.toFixed(1)}${unit}`}
          />
        ))}
      </div>
      <div className="mt-2.5 flex flex-wrap gap-x-4 gap-y-1 text-[12px]">
        {segments.map((s) => (
          <span key={s.name} className="inline-flex items-center gap-1.5 text-muted">
            <span className="h-2.5 w-2.5 rounded-sm" style={{ background: s.color }} />
            <span className="text-ink">{s.name}</span>
            <span className="tabular">
              {s.value.toFixed(1)}
              {unit}
            </span>
          </span>
        ))}
        {showFree && <span className={cn('tabular ml-auto text-muted')}>
          Free {(total - used).toFixed(1)}
          {unit}
        </span>}
      </div>
    </div>
  )
}
