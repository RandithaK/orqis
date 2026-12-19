import { BACKEND_URL } from '@/api/client'

export const assistantOverlay = new URLSearchParams(window.location.search).has('assistantOverlay')

class AssistantAudio {
  private context: AudioContext | null = null
  private stream: MediaStream | null = null
  private node: AudioWorkletNode | null = null
  private socket: WebSocket | null = null
  private playback: AudioBufferSourceNode | null = null
  private generation = 0
  private monitor: ReturnType<typeof setInterval> | null = null
  onDisconnect: ((reason?: string) => void) | null = null

  get inputDevice(): string { return localStorage.getItem('orqis.assistant.microphone') || '' }
  set inputDevice(id: string) { localStorage.setItem('orqis.assistant.microphone', id) }

  async inputs(): Promise<MediaDeviceInfo[]> {
    return (await navigator.mediaDevices.enumerateDevices()).filter(device => device.kind === 'audioinput')
  }

  async prepare(): Promise<void> {
    this.close()
    this.stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true,
      autoGainControl: true, channelCount: 1,
      ...(this.inputDevice ? { deviceId: { exact: this.inputDevice } } : {}) }, video: false })
    this.stream.getAudioTracks()[0].addEventListener('ended', () => { this.close(); this.onDisconnect?.() }, { once: true })
    this.context = new AudioContext({ sampleRate: 16000 })
    await this.context.resume()
    await this.context.audioWorklet.addModule(new URL('./assistant-worklet.js', import.meta.url))
  }

  async connect(token: string): Promise<void> {
    if (!this.context || !this.stream) throw new Error('Microphone is unavailable')
    const socket = new WebSocket(BACKEND_URL.replace(/^http/, 'ws') + '/ws/assistant/audio')
    this.socket = socket
    await new Promise<void>((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('Audio connection timed out')), 15000)
      socket.onopen = () => socket.send(JSON.stringify({ token, input_label: this.stream?.getAudioTracks()[0]?.label }))
      socket.onmessage = ({ data }) => {
        const event = JSON.parse(String(data)) as { type: string; wav?: string; audio_id?: string }
        if (event.type === 'ready') { clearTimeout(timeout); resolve() }
        else if (event.type === 'interrupt') this.stopPlayback()
        else if (event.type === 'audio' && event.wav) {
          void this.play(event.wav, () => {
            if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ type: 'played', audio_id: event.audio_id }))
          }).catch(() => { this.close(); this.onDisconnect?.() })
        }
      }
      socket.onerror = () => { clearTimeout(timeout); reject(new Error('Cannot connect microphone to the local engine')) }
      socket.onclose = () => {
        clearTimeout(timeout); reject(new Error('Local audio connection closed'))
        if (this.socket === socket) { this.close(); this.onDisconnect?.() }
      }
    })
    if (this.socket !== socket || !this.context || !this.stream) throw new Error('Microphone startup was cancelled')
    const source = this.context.createMediaStreamSource(this.stream)
    this.node = new AudioWorkletNode(this.context, 'orqis-microphone')
    let lastFrame = Date.now()
    this.node.port.onmessage = ({ data }: MessageEvent<ArrayBuffer>) => {
      lastFrame = Date.now()
      if (socket.readyState !== WebSocket.OPEN) return
      if (socket.bufferedAmount > 256000) { this.close(); this.onDisconnect?.(); return }
      socket.send(data)
    }
    const silent = this.context.createGain()
    silent.gain.value = 0
    source.connect(this.node).connect(silent).connect(this.context.destination)
    this.monitor = setInterval(() => {
      if (Date.now() - lastFrame > 5000) {
        this.close()
        this.onDisconnect?.('No microphone audio is arriving. Choose your microphone in Voice & memory, then start listening again.')
      } else if (this.context?.state === 'suspended') {
        void this.context.resume().catch(() => { this.close(); this.onDisconnect?.() })
      }
    }, 2000)
  }

  async play(wav: string, ended?: () => void): Promise<void> {
    this.stopPlayback()
    const generation = this.generation
    if (!this.context) this.context = new AudioContext()
    await this.context.resume()
    const bytes = Uint8Array.from(atob(wav), c => c.charCodeAt(0))
    const buffer = await this.context.decodeAudioData(bytes.buffer)
    if (this.generation !== generation) return
    const source = this.context.createBufferSource()
    source.buffer = buffer
    source.connect(this.context.destination)
    source.onended = () => { if (this.generation === generation) { this.playback = null; ended?.() } }
    this.playback = source
    source.start()
  }

  mute(value: boolean): void {
    this.stream?.getTracks().forEach(t => { t.enabled = !value })
    this.stopPlayback()
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify({ type: 'mute', value }))
  }

  stopPlayback(): void {
    this.generation++
    this.playback?.stop()
    this.playback?.disconnect()
    this.playback = null
  }

  close(): void {
    if (this.monitor) clearInterval(this.monitor)
    this.monitor = null
    this.stopPlayback()
    const socket = this.socket
    this.socket = null
    if (socket) { socket.onclose = null; socket.close() }
    this.node?.disconnect(); this.node = null
    this.stream?.getTracks().forEach(t => t.stop()); this.stream = null
    void this.context?.close(); this.context = null
  }
}

export const assistantAudio = new AssistantAudio()
