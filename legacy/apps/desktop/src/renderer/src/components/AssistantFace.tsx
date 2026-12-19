import { useEffect, useRef } from 'react'
import { useAssistant } from '@/store/assistant'
import { cn } from '@/lib/util'

type Point = [number, number, number]
type Wire = { points: Point[]; emphasis: number }

const gaussian = (value: number, width: number): number => Math.exp(-((value / width) ** 2))

// A shaped head surface, with recessed eyes, cheekbones and a raised nose bridge.
function surface(y: number, angle: number): Point {
  const radius = Math.sqrt(Math.max(0, 1 - y * y))
  const jaw = 1 - Math.max(0, y) * 0.28
  const x = Math.sin(angle) * radius * 0.72 * jaw
  const front = Math.max(0, Math.cos(angle))
  let z = Math.cos(angle) * radius * 0.57
  const eyes = gaussian(Math.abs(x) - 0.29, 0.16) * gaussian(y + 0.13, 0.13)
  const nose = gaussian(x, 0.105) * (0.18 * gaussian(y - 0.02, 0.34) + 0.22 * gaussian(y - 0.23, 0.12))
  const cheeks = gaussian(Math.abs(x) - 0.4, 0.2) * gaussian(y - 0.17, 0.2) * 0.08
  z += front ** 6 * (nose + cheeks - eyes * 0.12)
  return [x, y, z]
}

function createMesh(): Wire[] {
  const wires: Wire[] = []
  for (let row = 1; row < 23; row++) {
    const y = -1 + row / 12
    wires.push({ points: Array.from({ length: 49 }, (_, i) => surface(y, -Math.PI + i * Math.PI / 24)), emphasis: 0.48 })
  }
  for (let column = 0; column < 32; column++) {
    const angle = -Math.PI + column * Math.PI / 16
    wires.push({ points: Array.from({ length: 35 }, (_, i) => surface(-0.985 + i * 1.97 / 34, angle)), emphasis: 0.36 })
  }
  return wires
}

const MESH = createMesh()

export function AssistantFace({ compact = false, className }: { compact?: boolean; className?: string }): JSX.Element {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    const canvas = canvasRef.current
    const ctx = canvas?.getContext('2d')
    if (!canvas || !ctx) return
    const size = compact ? 56 : 112
    const dpr = Math.min(window.devicePixelRatio || 1, 2)
    canvas.width = size * dpr
    canvas.height = size * dpr
    ctx.scale(dpr, dpr)
    const motion = window.matchMedia('(prefers-reduced-motion: reduce)')
    let frame = 0
    let lastFrame = -Infinity
    let elapsed = 0
    let visible = true
    let energy = 0

    const draw = (timestamp: number): void => {
      frame = 0
      if (document.hidden || !visible) return
      if (timestamp - lastFrame < 1000 / 30) {
        frame = requestAnimationFrame(draw)
        return
      }
      const delta = Number.isFinite(lastFrame) ? Math.min(timestamp - lastFrame, 80) : 0
      lastFrame = timestamp
      if (!motion.matches) elapsed += delta / 1000
      const t = motion.matches ? 0 : elapsed
      const { status, microphone: mic } = useAssistant.getState()
      const current = status?.state || 'off'
      const quiet = !!status?.muted
      const speaking = current === 'speaking' && !quiet
      const listening = current === 'listening' && !quiet
      const processing = ['thinking', 'acting'].includes(current) && !quiet
      const fresh = !!mic?.last_frame_at && Date.now() - mic.last_frame_at * 1000 < 2500
      const target = listening && fresh ? Math.min(1, (mic?.level || 0) * 8) : 0
      energy += (target - energy) * 0.18
      const color = quiet ? '135, 159, 155' : current === 'error' ? '255, 145, 131'
        : current === 'awaiting' ? '247, 199, 118' : processing ? '133, 197, 255' : '107, 239, 198'
      const yaw = -0.16 + Math.sin(t * 0.65) * (processing ? 0.23 : 0.14)
      const pitch = Math.sin(t * 0.8) * 0.035
      const cosYaw = Math.cos(yaw), sinYaw = Math.sin(yaw)
      const cosPitch = Math.cos(pitch), sinPitch = Math.sin(pitch)
      const scale = size * 0.345
      const project = ([x, y, z]: Point): Point => {
        const rx = x * cosYaw + z * sinYaw
        const rz = z * cosYaw - x * sinYaw
        const ry = y * cosPitch - rz * sinPitch
        const depth = rz * cosPitch + y * sinPitch
        const perspective = 3.8 / (3.8 - depth)
        return [size / 2 + rx * scale * perspective, size * 0.48 + ry * scale * perspective, depth]
      }
      ctx.clearRect(0, 0, size, size)
      const halo = ctx.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2)
      halo.addColorStop(0, `rgba(${color}, ${quiet ? 0.035 : 0.09 + energy * 0.07})`)
      halo.addColorStop(1, `rgba(${color}, 0)`)
      ctx.fillStyle = halo
      ctx.fillRect(0, 0, size, size)

      // Broken orbital arcs frame the face without obscuring its silhouette.
      ctx.lineWidth = 0.65
      for (let i = 0; i < 3; i++) {
        const angle = i * Math.PI * 2 / 3 + (processing ? t * 0.45 : t * 0.08)
        ctx.beginPath()
        ctx.arc(size / 2, size / 2, size * (0.455 + energy * 0.015), angle, angle + 1.18)
        ctx.strokeStyle = `rgba(${color}, ${quiet ? 0.13 : 0.3})`
        ctx.stroke()
      }

      const reveal = motion.matches ? 1 : Math.min(1, elapsed / 1.15)
      const scan = Math.sin(t * 1.4) * 0.9
      for (const wire of MESH) {
        ctx.beginPath()
        let depth = 0
        const count = Math.max(2, Math.ceil(wire.points.length * reveal))
        for (let i = 0; i < count; i++) {
          const [x, y, z] = project(wire.points[i])
          if (i === 0) ctx.moveTo(x, y)
          else ctx.lineTo(x, y)
          depth += z
        }
        depth /= count
        const highlight = !quiet && !motion.matches ? gaussian(wire.points[0][1] - scan, 0.12) * 0.16 : 0
        const alpha = (depth > 0 ? wire.emphasis : 0.075) + highlight
        ctx.strokeStyle = `rgba(${color}, ${alpha * (quiet ? 0.5 : 1)})`
        ctx.lineWidth = compact ? 0.45 : 0.6
        ctx.stroke()
      }

      const strokeFeature = (points: Point[], alpha = 0.9, width = 1): void => {
        ctx.beginPath()
        points.forEach((point, i) => {
          const [x, y] = project(point)
          if (i === 0) ctx.moveTo(x, y)
          else ctx.lineTo(x, y)
        })
        ctx.strokeStyle = `rgba(${color}, ${alpha * reveal * (quiet ? 0.55 : 1)})`
        ctx.lineWidth = width * (compact ? 0.7 : 1)
        ctx.lineCap = 'round'
        ctx.stroke()
      }

      // Narrow luminous eyes blink; the mouth articulates only during speech.
      const blink = !motion.matches && t % 6.2 > 5.95 ? 0.12 : 1
      for (const side of [-1, 1]) {
        const eye: Point[] = Array.from({ length: 25 }, (_, i) => {
          const a = i * Math.PI / 12
          return [side * 0.285 + Math.cos(a) * 0.13, -0.135 + Math.sin(a) * 0.047 * blink, 0.54]
        })
        strokeFeature(eye, 0.95, 1.1)
        strokeFeature([[side * 0.13, -0.26, 0.56], [side * 0.3, -0.3, 0.55], [side * 0.46, -0.25, 0.48]], 0.65, 0.8)
      }
      strokeFeature([[-0.065, -0.03, 0.72], [-0.085, 0.22, 0.85], [0, 0.28, 0.92], [0.085, 0.22, 0.85]], 0.55, 0.7)
      const opening = speaking && !motion.matches ? (0.025 + Math.abs(Math.sin(t * 10) * Math.sin(t * 6.3)) * 0.1) : 0.008
      const mouth: Point[] = Array.from({ length: 33 }, (_, i) => {
        const a = i * Math.PI / 16
        return [Math.cos(a) * 0.19, 0.49 + Math.sin(a) * opening, 0.58]
      })
      strokeFeature(mouth, 0.85, 0.9)

      // A small activity light anchors the hologram to the interface.
      ctx.beginPath()
      ctx.arc(size / 2, size * 0.93, compact ? 1 : 1.4, 0, Math.PI * 2)
      ctx.fillStyle = `rgba(${color}, ${quiet ? 0.35 : 0.65 + Math.sin(t * 2) * 0.2})`
      ctx.fill()
      if (!motion.matches) frame = requestAnimationFrame(draw)
    }

    const resume = (): void => {
      if (frame) cancelAnimationFrame(frame)
      lastFrame = -Infinity
      frame = requestAnimationFrame(draw)
    }
    const observer = new IntersectionObserver(entries => {
      visible = entries[0].isIntersecting
      if (visible) resume()
      else { cancelAnimationFrame(frame); frame = 0 }
    })
    observer.observe(canvas)
    document.addEventListener('visibilitychange', resume)
    motion.addEventListener('change', resume)
    // State changes still redraw a static portrait when reduced motion is enabled.
    const unsubscribe = useAssistant.subscribe((next, previous) => {
      if (motion.matches && (next.status?.state !== previous.status?.state || next.status?.muted !== previous.status?.muted)) resume()
    })
    resume()
    return () => {
      cancelAnimationFrame(frame)
      observer.disconnect()
      document.removeEventListener('visibilitychange', resume)
      motion.removeEventListener('change', resume)
      unsubscribe()
    }
  }, [compact])

  return <div aria-hidden="true" className={cn('assistant-face', compact ? 'h-14 w-14 rounded-2xl' : 'h-28 w-28 rounded-[26px]', className)}>
    <canvas ref={canvasRef} className="block h-full w-full" />
  </div>
}
