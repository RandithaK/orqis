import { useEffect, useState } from 'react'
import { Copy, Minus, Square, X } from 'lucide-react'

/** Frameless-window drag strip with the window controls. Pages carry their own titles. */
export function TitleBar(): JSX.Element {
  const bridge = window.orqis
  const [maximized, setMaximized] = useState(false)

  useEffect(() => bridge?.window.onMaximizedChange(setMaximized), [bridge])

  return (
    <header className="drag flex h-10 shrink-0 items-center justify-end">
      {bridge && bridge.platform !== 'darwin' && (
        <div className="no-drag flex h-full">
          <button aria-label="Minimise" onClick={bridge.window.minimize} className="flex h-full w-12 items-center justify-center text-ink/80 hover:bg-surface-3">
            <Minus className="h-4 w-4" strokeWidth={1.6} />
          </button>
          <button aria-label={maximized ? 'Restore' : 'Maximise'} onClick={bridge.window.toggleMaximize} className="flex h-full w-12 items-center justify-center text-ink/80 hover:bg-surface-3">
            {maximized ? <Copy className="h-3.5 w-3.5 -scale-x-100" strokeWidth={1.6} /> : <Square className="h-3.5 w-3.5" strokeWidth={1.6} />}
          </button>
          <button aria-label="Close" onClick={bridge.window.close} className="flex h-full w-12 items-center justify-center text-ink/80 hover:bg-[#e81123] hover:text-white">
            <X className="h-[18px] w-[18px]" strokeWidth={1.6} />
          </button>
        </div>
      )}
    </header>
  )
}
