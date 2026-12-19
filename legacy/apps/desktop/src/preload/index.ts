import { contextBridge, ipcRenderer, webUtils } from 'electron'

const backendArg = process.argv.find((a) => a.startsWith('--orqis-backend='))

const api = {
  assistant: {
    showOverlay: (show: boolean): void => ipcRenderer.send('assistant:overlay', show),
    command: (command: 'stop' | 'interrupt' | 'mute' | 'toggle'): void => ipcRenderer.send('assistant:command', command),
    extensionPath: (): Promise<string> => ipcRenderer.invoke('assistant:extension-path'),
    onCommand: (callback: (command: string) => void): (() => void) => {
      const listener = (_: unknown, command: string): void => callback(command)
      ipcRenderer.on('assistant:command', listener)
      return () => ipcRenderer.removeListener('assistant:command', listener)
    }
  },
  platform: process.platform,
  /** Absolute path of a file chosen in an <input type="file"> (File.path was removed in Electron 32). */
  pathForFile: (file: File): string => webUtils.getPathForFile(file),
  /** Native folder picker; resolves to an absolute path or null if cancelled. */
  pickFolder: (): Promise<string | null> => ipcRenderer.invoke('dialog:pick-folder'),
  /** Open a file with its default app; resolves to an error message, or '' on success. */
  openPath: (path: string): Promise<string> => ipcRenderer.invoke('shell:open-path', path),
  showInFolder: (path: string): void => ipcRenderer.send('shell:show-item', path),
  /** Base URL of the local Orqis engine (FastAPI). */
  backendUrl: backendArg ? backendArg.slice('--orqis-backend='.length) : 'http://127.0.0.1:8765',
  window: {
    minimize: (): void => ipcRenderer.send('window:minimize'),
    toggleMaximize: (): void => ipcRenderer.send('window:toggle-maximize'),
    close: (): void => ipcRenderer.send('window:close'),
    onMaximizedChange: (cb: (maximized: boolean) => void): (() => void) => {
      const listener = (_: unknown, value: boolean): void => cb(value)
      ipcRenderer.on('window:maximized', listener)
      return () => ipcRenderer.removeListener('window:maximized', listener)
    }
  }
}

export type OrqisBridge = typeof api

contextBridge.exposeInMainWorld('orqis', api)
