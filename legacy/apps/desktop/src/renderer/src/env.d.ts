/// <reference types="vite/client" />
import type { OrqisBridge } from '../../preload'

declare global {
  interface Window {
    /** Present only when running inside Electron. */
    orqis?: OrqisBridge
  }
}

export {}
