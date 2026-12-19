const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const root = path.resolve(__dirname, '..')

test('microphone PCM keeps sample rate and pitch at supported browser rates', () => {
  const source = fs.readFileSync(path.join(root, 'apps/desktop/src/renderer/src/lib/assistant-worklet.js'), 'utf8')
  for (const sampleRate of [16000, 44100, 48000]) {
    const frames = []
    const context = vm.createContext({ sampleRate, Int16Array, Math,
      AudioWorkletProcessor: class { constructor() { this.port = { postMessage: buffer => frames.push(new Int16Array(buffer)) } } },
      registerProcessor: (_name, ctor) => { context.processor = new ctor() } })
    vm.runInContext(source, context)
    for (let start = 0; start < sampleRate; start += 128) {
      const samples = Float32Array.from({ length: Math.min(128, sampleRate-start) }, (_, i) => Math.sin((i+start)*2*Math.PI*440/sampleRate)*0.5)
      context.processor.process([[samples]])
    }
    const pcm = frames.flatMap(frame => Array.from(frame))
    assert.ok(pcm.length >= 14400 && pcm.length <= 16000, `sample count at ${sampleRate}`)
    const rms = Math.sqrt(pcm.reduce((sum, value) => sum+(value/32767)**2, 0)/pcm.length)
    assert.ok(rms > 0.34 && rms < 0.36, `amplitude at ${sampleRate}`)
    const crossings = pcm.reduce((sum, value, i) => sum+(i && pcm[i-1] <= 0 && value > 0 ? 1 : 0), 0)
    assert.ok(Math.abs(crossings / (pcm.length/16000) - 440) < 2, `pitch at ${sampleRate}`)
  }
})

function audioClient() {
  const ts = require(path.join(root, 'apps/desktop/node_modules/typescript'))
  const source = fs.readFileSync(path.join(root, 'apps/desktop/src/renderer/src/lib/assistantAudio.ts'), 'utf8')
    .replace("new URL('./assistant-worklet.js', import.meta.url)", "'file:///assistant-worklet.js'")
  const js = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText
  const sockets = []; const monitors = new Map(); const storage = new Map(); let now = 1000; let constraints; let node; let context
  const track = { label: 'Chosen microphone', enabled: true, stopped: false, addEventListener() {}, stop() { this.stopped = true } }
  const stream = { getAudioTracks: () => [track], getTracks: () => [track] }
  const runtime = { exports: {}, require: () => ({ BACKEND_URL: 'http://127.0.0.1:8765' }),
    window: { location: { search: '' } }, URLSearchParams, console,
    navigator: { mediaDevices: { getUserMedia: async value => { constraints = value; return stream } } },
    localStorage: { getItem: key => storage.get(key), setItem: (key, value) => storage.set(key, value) },
    Date: class extends Date { static now() { return now } },
    AudioContext: class {
      constructor() { context = this; this.state = 'running'; this.resumed = 0; this.destination = {}; this.audioWorklet = { addModule: async () => {} } }
      async resume() { this.resumed++; this.state = 'running' }
      async close() { this.state = 'closed' }
      createMediaStreamSource() { return { connect: target => target } }
      createGain() { return { gain: {}, connect: target => target } }
    },
    AudioWorkletNode: class { constructor() { node = this; this.port = {} } connect(target) { return target } disconnect() {} },
    WebSocket: class {
      static OPEN = 1
      constructor() { this.readyState = 1; this.sent = []; sockets.push(this) }
      send(data) { this.sent.push(data) }
      close() { this.closed = true; this.onclose?.() }
    },
    setTimeout, clearTimeout, setInterval: callback => { monitors.set(1, callback); return 1 }, clearInterval: id => monitors.delete(id) }
  vm.runInNewContext(js, runtime)
  return { audio: runtime.exports.assistantAudio, sockets, track, monitors,
    get constraints() { return constraints }, get context() { return context },
    async connect() { const promise = this.audio.connect('test-token'); const socket = sockets.at(-1); socket.onopen(); socket.onmessage({ data: '{"type":"ready"}' }); await promise },
    frame() { node.port.onmessage({ data: new Int16Array(1600).buffer }) },
    tick(ms) { now += ms; for (const callback of [...monitors.values()]) callback() } }
}

test('chosen microphone sends PCM and reports a stalled capture instead of waiting silently', async () => {
  const client = audioClient(); const errors = []
  client.audio.inputDevice = 'microphone-2'
  client.audio.onDisconnect = reason => errors.push(reason)
  await client.audio.prepare(); await client.connect()
  assert.equal(client.constraints.audio.deviceId.exact, 'microphone-2')
  assert.equal(JSON.parse(client.sockets[0].sent[0]).input_label, 'Chosen microphone')
  client.tick(4000); client.frame(); client.tick(4000)
  assert.equal(errors.length, 0)
  assert.ok(client.sockets[0].sent[1] instanceof ArrayBuffer)
  client.tick(2000)
  assert.match(errors[0], /No microphone audio/)
  assert.ok(client.track.stopped && client.sockets[0].closed)
  assert.equal(client.monitors.size, 0)
})

test('suspended audio capture resumes and ending the session removes its watchdog', async () => {
  const client = audioClient()
  await client.audio.prepare(); await client.connect()
  client.context.state = 'suspended'; client.tick(2000)
  assert.equal(client.context.state, 'running')
  assert.equal(client.context.resumed, 2)
  client.audio.close()
  assert.equal(client.monitors.size, 0)
})

function eventsClient() {
  const ts = require(path.join(root, 'apps/desktop/node_modules/typescript'))
  const source = fs.readFileSync(path.join(root, 'apps/desktop/src/renderer/src/api/client.ts'), 'utf8')
  const js = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText
  const timers = new Map(); const sockets = []; let now = 0; let next = 0
  const context = { exports: {}, window: {}, Headers, fetch,
    WebSocket: class {
      constructor(url) { this.url = url; this.closed = false; sockets.push(this) }
      close() { this.closed = true; this.onclose?.() }
    },
    setTimeout: (callback, delay) => { timers.set(++next, { at: now+delay, callback }); return next },
    clearTimeout: id => timers.delete(id), console }
  vm.runInNewContext(js, context)
  const tick = duration => {
    const end = now+duration
    for (;;) {
      const entry = [...timers.entries()].filter(([,t]) => t.at <= end).sort((a,b) => a[1].at-b[1].at)[0]
      if (!entry) break
      now = entry[1].at; timers.delete(entry[0]); entry[1].callback()
    }
    now = end
  }
  return { sockets, tick, connect: context.exports.connectEvents }
}

test('a stalled engine handshake reconnects, and cleanup stops every retry', () => {
  const client = eventsClient()
  const stop = client.connect({ onEvent: () => {} })
  assert.equal(client.sockets.length, 1)
  client.tick(9000)
  assert.equal(client.sockets[0].closed, true)
  assert.equal(client.sockets.length, 2)
  stop(); client.tick(60000)
  assert.equal(client.sockets.length, 2)
})

test('a live engine connection stays open and discards stale socket events', () => {
  const client = eventsClient(); const received = []
  const stop = client.connect({ onEvent: event => received.push(event.type) })
  const old = client.sockets[0]
  client.tick(9000)
  old.onmessage({ data: '{"type":"stale"}' })
  const current = client.sockets[1]
  current.onopen(); current.onmessage({ data: '{"type":"hello"}' })
  client.tick(60000)
  assert.deepEqual(received, ['hello'])
  assert.equal(current.closed, false)
  assert.equal(client.sockets.length, 2)
  stop()
})
