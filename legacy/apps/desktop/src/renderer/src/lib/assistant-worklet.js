/* Local microphone resampling; no recording or persistence. */
class OrqisMicrophone extends AudioWorkletProcessor {
  constructor() {
    super()
    this.frame = new Int16Array(1600)
    this.index = 0
    this.phase = 0
    this.sum = 0
    this.count = 0
    this.ratio = sampleRate / 16000
  }
  process(inputs) {
    const input = inputs[0]?.[0]
    if (!input) return true
    for (const sample of input) {
      this.sum += sample; this.count++; this.phase++
      if (this.phase >= this.ratio) {
        const value = Math.max(-1, Math.min(1, this.sum / this.count))
        this.frame[this.index++] = Math.round(value * 32767)
        this.phase -= this.ratio; this.sum = 0; this.count = 0
        if (this.index === this.frame.length) {
          this.port.postMessage(this.frame.buffer, [this.frame.buffer])
          this.frame = new Int16Array(1600); this.index = 0
        }
      }
    }
    return true
  }
}
registerProcessor('orqis-microphone', OrqisMicrophone)
