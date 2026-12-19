const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')

const root = path.resolve(__dirname, '..')
const srcRoot = path.join(root, 'apps/desktop/src/renderer/src')

function createStoreHarness() {
  const ts = require(path.join(root, 'apps/desktop/node_modules/typescript'))
  const zustand = require(path.join(root, 'apps/desktop/node_modules/zustand'))

  let nowMs = 10_000
  let nextTimerId = 0
  const timers = new Map()
  const intervals = new Map()
  const storage = new Map()
  const sockets = []
  const requests = []
  const routes = []
  const overlayCalls = []
  const assistantCommands = []

  const setTimer = (callback, delay = 0) => {
    const id = ++nextTimerId
    timers.set(id, { at: nowMs + delay, callback })
    return id
  }
  const clearTimer = (id) => {
    timers.delete(id)
  }
  const setInt = (callback, delay = 1000) => {
    const id = ++nextTimerId
    intervals.set(id, { at: nowMs + delay, delay, callback })
    return id
  }
  const clearInt = (id) => {
    intervals.delete(id)
  }

  const flushMicrotasks = async () => {
    for (let i = 0; i < 6; i++) await Promise.resolve()
  }

  const tick = async (durationMs) => {
    const end = nowMs + durationMs
    for (;;) {
      let nextKind = null
      let nextId = null
      let nextEntry = null
      for (const [id, entry] of timers.entries()) {
        if (entry.at <= end && (!nextEntry || entry.at < nextEntry.at)) {
          nextKind = 'timeout'
          nextId = id
          nextEntry = entry
        }
      }
      for (const [id, entry] of intervals.entries()) {
        if (entry.at <= end && (!nextEntry || entry.at < nextEntry.at)) {
          nextKind = 'interval'
          nextId = id
          nextEntry = entry
        }
      }
      if (!nextEntry) break
      nowMs = nextEntry.at
      if (nextKind === 'timeout') {
        timers.delete(nextId)
        await nextEntry.callback()
      } else {
        nextEntry.at = nowMs + nextEntry.delay
        await nextEntry.callback()
      }
      await flushMicrotasks()
    }
    nowMs = end
    await flushMicrotasks()
  }

  const mockRoute = (method, pathPattern, handler) => {
    routes.push({ method: method.toUpperCase(), pathPattern, handler })
  }

  const mockFetch = async (url, init = {}) => {
    const method = (init.method || 'GET').toUpperCase()
    const parsedUrl = new URL(String(url))
    const pathWithQuery = parsedUrl.pathname + parsedUrl.search
    const headers = {}
    if (init.headers instanceof Headers) {
      for (const [k, v] of init.headers.entries()) headers[k.toLowerCase()] = v
    } else if (init.headers) {
      for (const [k, v] of Object.entries(init.headers)) headers[k.toLowerCase()] = String(v)
    }
    const body = init.body ? JSON.parse(String(init.body)) : undefined
    requests.push({ method, path: pathWithQuery, pathname: parsedUrl.pathname, search: parsedUrl.search, headers, body })

    for (let i = routes.length - 1; i >= 0; i--) {
      const r = routes[i]
      if (r.method !== method) continue
      const matched =
        typeof r.pathPattern === 'string'
          ? r.pathPattern === pathWithQuery || r.pathPattern === parsedUrl.pathname
          : r.pathPattern.test(pathWithQuery)
      if (!matched) continue
      const res = typeof r.handler === 'function' ? await r.handler({ method, path: pathWithQuery, pathname: parsedUrl.pathname, search: parsedUrl.search, headers, body }) : r.handler
      const status = res?.status ?? 200
      const payload = res && 'body' in res ? res.body : res
      return {
        ok: status >= 200 && status < 300,
        status,
        async json() {
          return payload
        },
        async text() {
          return typeof payload === 'string' ? payload : JSON.stringify(payload)
        }
      }
    }
    return {
      ok: false,
      status: 404,
      async json() {
        return { detail: `Unmocked route ${method} ${pathWithQuery}` }
      },
      async text() {
        return JSON.stringify({ detail: `Unmocked route ${method} ${pathWithQuery}` })
      }
    }
  }

  class MockWebSocket {
    static OPEN = 1
    constructor(url) {
      this.url = url
      this.readyState = 1
      this.bufferedAmount = 0
      this.closed = false
      this.sent = []
      sockets.push(this)
    }
    send(data) {
      this.sent.push(data)
    }
    close() {
      this.closed = true
      this.readyState = 3
      this.onclose?.()
    }
  }

  const windowObj = {
    location: { search: '' },
    orqis: {
      backendUrl: 'http://127.0.0.1:8765',
      assistant: {
        showOverlay: (visible) => overlayCalls.push(visible),
        command: (cmd) => assistantCommands.push(cmd)
      }
    }
  }

  const sandbox = {
    console,
    Headers,
    URL,
    URLSearchParams,
    Math,
    Date: class extends Date {
      constructor(...args) {
        if (args.length === 0) super(nowMs)
        else super(...args)
      }
      static now() {
        return nowMs
      }
    },
    performance: { now: () => nowMs },
    localStorage: {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
      removeItem: (k) => storage.delete(k)
    },
    window: windowObj,
    navigator: {
      mediaDevices: {
        enumerateDevices: async () => [],
        getUserMedia: async () => ({
          getAudioTracks: () => [{ label: 'Test Mic', enabled: true, addEventListener() {}, stop() {} }],
          getTracks: () => [{ enabled: true, stop() {} }]
        })
      }
    },
    AudioContext: class {
      constructor() {
        this.state = 'running'
        this.destination = {}
        this.audioWorklet = { addModule: async () => {} }
      }
      async resume() {
        this.state = 'running'
      }
      async close() {
        this.state = 'closed'
      }
      createMediaStreamSource() {
        return { connect: (t) => t }
      }
      createGain() {
        return { gain: { value: 0 }, connect: (t) => t }
      }
      createBufferSource() {
        return { connect: () => {}, start: () => {}, stop: () => {}, disconnect: () => {} }
      }
      async decodeAudioData(buf) {
        return buf
      }
    },
    AudioWorkletNode: class {
      constructor() {
        this.port = {}
      }
      connect(t) {
        return t
      }
      disconnect() {}
    },
    WebSocket: MockWebSocket,
    fetch: mockFetch,
    setTimeout: setTimer,
    clearTimeout: clearTimer,
    setInterval: setInt,
    clearInterval: clearInt,
    atob: (b64) => Buffer.from(b64, 'base64').toString('binary'),
    btoa: (bin) => Buffer.from(bin, 'binary').toString('base64')
  }
  const envEntries = Object.entries(sandbox)
  const envNames = envEntries.map(([k]) => k)
  const envValues = envEntries.map(([, v]) => v)
  const moduleCache = new Map()

  const resolveTs = (fromFile, spec) => {
    const base = spec.startsWith('@/')
      ? path.join(srcRoot, spec.slice(2))
      : path.resolve(path.dirname(fromFile), spec)
    for (const candidate of [base, `${base}.ts`, `${base}.tsx`, path.join(base, 'index.ts')]) {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate
    }
    throw new Error(`Cannot resolve module '${spec}' from '${fromFile}'`)
  }

  const loadModule = (relOrAbsPath) => {
    const filePath = path.isAbsolute(relOrAbsPath) ? relOrAbsPath : path.join(srcRoot, relOrAbsPath)
    if (moduleCache.has(filePath)) return moduleCache.get(filePath).exports

    let source = fs.readFileSync(filePath, 'utf8')
    if (filePath.endsWith('assistantAudio.ts')) {
      source = source.replace("new URL('./assistant-worklet.js', import.meta.url)", "'file:///assistant-worklet.js'")
    }
    const js = ts.transpileModule(source, {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2022,
        esModuleInterop: true
      }
    }).outputText

    const mod = { exports: {} }
    moduleCache.set(filePath, mod)
    const localRequire = (spec) => {
      if (spec === 'zustand') return zustand
      return loadModule(resolveTs(filePath, spec))
    }
    // Compile in the current realm so Objects/Arrays/Errors match assert.deepEqual & instanceof checks.
    const wrapper = new Function(
      'exports',
      'require',
      'module',
      '__filename',
      '__dirname',
      ...envNames,
      `${js}\n//# sourceURL=${filePath}`
    )
    wrapper(mod.exports, localRequire, mod, filePath, path.dirname(filePath), ...envValues)
    return mod.exports
  }

  const setupDefaultRoutes = () => {
    mockRoute('GET', '/api/models', { models: [], runtime: { provider: 'llama_cpp', available: true, detail: 'ok', version: 'b12844', build: 'llama.cpp-b12844', kv_cache_type: 'q8_0', vram_overhead_gb: 0.35, default_gpu_layers: 99 }, budget_gb: 8, committed_gb: 0 })
    mockRoute('GET', '/api/catalog', { models: [] })
    mockRoute('GET', '/api/storage', { directory: '/tmp/models', files: [], used_gb: 0, disk_free_gb: 100, disk_total_gb: 200 })
    mockRoute('GET', '/api/conversations', { conversations: [] })
    mockRoute('GET', '/api/tools', { groups: [], roots: [], snapshot: true, shell_allowlist: ['git'], sandbox: { ready: true, path: '/tmp/venv', packages_wanted: [], setting_up: false }, approvals: [] })
    mockRoute('GET', '/api/tools/activity', { activity: [] })
    mockRoute('GET', '/api/agents', { agents: [] })
    mockRoute('GET', '/api/projects', { projects: [] })
    mockRoute('GET', '/api/images', { runtime: { ready: true, setting_up: false, error: null, log: [], packages: [], path: '' }, models: [], ready: true, default_model: 'sd-turbo', active: null, resident: null, device: 'CPU', output_folder: 'images' })
    mockRoute('GET', '/api/assistant/status', {
      state: 'off', error: null, session_id: null, turn_id: '', conversation_id: null,
      voice: false, testing: false, muted: false,
      microphone: { connected: false, level: 0, last_frame_at: 0, last_sound_at: 0, label: '' },
      runtime_ready: true, model_ready: true, visual_ready: true,
      settings: { wake_phrase: 'Hey Orquis', voice: 3, speed: 1.0, auto_memory: true, followup_seconds: 30, wake_threshold: 0.35 },
      setup: { state: 'idle', stage: '' },
      browser: { connected: false, paired: false, name: 'Chrome / Edge' },
      memories: [], messages: []
    })
    mockRoute('GET', '/api/settings', {
      vram_budget_gb: 8.0, vram_ceiling_gb: 7.4, ram_budget_gb: 32.0,
      threads: 8, batch_size: 512, gpu_layers: 99, flash_attn: true,
      provider: 'llama_cpp', restart_required: false, customised: []
    })
    mockRoute('GET', '/api/runtime', {
      provider: 'llama_cpp', available: true, detail: 'ok', version: 'b12844',
      build: 'llama.cpp-b12844', kv_cache_type: 'q8_0', vram_overhead_gb: 0.35, default_gpu_layers: 99
    })
  }

  return {
    loadModule,
    mockRoute,
    setupDefaultRoutes,
    tick,
    advanceClock: (ms) => {
      nowMs += ms
    },
    sockets,
    requests,
    storage,
    overlayCalls,
    assistantCommands,
    timers,
    cleanup: () => {
      timers.clear()
      intervals.clear()
    }
  }
}

test('connection store enters live mode on hello, hydrates stores, and routes EventBus frames', async () => {
  const h = createStoreHarness()
  h.setupDefaultRoutes()
  h.mockRoute('GET', '/api/settings', {
    vram_budget_gb: 7.4, vram_ceiling_gb: 7.4, ram_budget_gb: 28.0,
    threads: 8, batch_size: 512, gpu_layers: 99, flash_attn: true,
    provider: 'llama_cpp', restart_required: false, customised: []
  })

  const { startEngineConnection, useConnection, isLive } = h.loadModule('store/connection.ts')
  const { useApp } = h.loadModule('store/app.ts')
  const { useResources } = h.loadModule('store/resources.ts')
  const { useRun } = h.loadModule('store/run.ts')
  const { useEngineSettings } = h.loadModule('store/settings.ts')

  const stop = startEngineConnection()
  assert.equal(useConnection.getState().status, 'connecting')
  assert.equal(isLive(), false)
  assert.equal(h.sockets.length, 1)

  const ws = h.sockets[0]
  ws.onopen()
  ws.onmessage({
    data: JSON.stringify({
      type: 'hello',
      data: {
        version: '0.1.0',
        system: {
          os: 'Linux',
          cpu_name: 'Test CPU',
          cpu_cores: 8,
          cpu_threads: 16,
          ram_total_gb: 32,
          gpu: { name: 'Fake RTX', vram_total_gb: 8.0, driver: '999.99' },
          budgets: { vram_gb: 7.4, ram_gb: 28.0 },
          sample_interval_s: 1.0
        },
        history: [
          {
            ts: 1000, cpu_percent: 12.5, ram_used_gb: 8.4, ram_total_gb: 32,
            gpu_util_percent: 15, vram_used_gb: 1.2, vram_total_gb: 8.0,
            gpu_temp_c: 45, gpu_power_w: 22.0, cpu_temp_c: 50, gpu_processes: []
          }
        ]
      }
    })
  })
  await h.tick(0)

  assert.equal(useConnection.getState().status, 'live')
  assert.equal(isLive(), true)
  assert.equal(useConnection.getState().version, '0.1.0')
  assert.equal(useApp.getState().settings.vramLimit, 7.4)
  assert.equal(useApp.getState().settings.ramLimit, 28.0)
  assert.equal(useRun.getState().mode, 'chat')
  assert.deepEqual(useRun.getState().runs, {})
  assert.equal(useResources.getState().cpu, 12.5)
  assert.equal(useResources.getState().history.cpu.length, 90)

  // Verify initial hydration GET calls were issued
  const fetchedPaths = new Set(h.requests.map((r) => r.pathname))
  for (const expected of ['/api/models', '/api/catalog', '/api/storage', '/api/conversations', '/api/tools', '/api/tools/activity', '/api/agents', '/api/projects', '/api/images', '/api/assistant/status', '/api/settings']) {
    assert.ok(fetchedPaths.has(expected), `expected initial GET ${expected}`)
  }

  // EventBus routing: settings.changed -> useEngineSettings + useApp budgets
  ws.onmessage({
    data: JSON.stringify({
      type: 'settings.changed',
      ts: 1001,
      data: {
        vram_budget_gb: 6.5, vram_ceiling_gb: 7.4, ram_budget_gb: 20.0,
        threads: 4, batch_size: 256, gpu_layers: 32, flash_attn: false,
        provider: 'llama_cpp', restart_required: false, customised: ['vram_budget_gb']
      }
    })
  })
  assert.equal(useEngineSettings.getState().settings.threads, 4)
  assert.equal(useApp.getState().settings.vramLimit, 6.5)

  // Disposer cancels timers & closes socket cleanly
  stop()
  assert.equal(ws.closed, true)
  h.cleanup()
})

test('chat store handles send, event-before-http deduplication, deltas, tool upserts, completion, and management', async () => {
  const h = createStoreHarness()
  h.setupDefaultRoutes()

  const { useChat, liveTokensPerSecond } = h.loadModule('store/chat.ts')
  const { useProjects } = h.loadModule('store/projects.ts')

  useProjects.getState().setActive('proj_1')

  h.mockRoute('POST', '/api/chat', ({ headers, body }) => {
    assert.equal(headers['x-orqis-client'], 'studio')
    assert.equal(body.project_id, 'proj_1')
    // Simulate chat.started arriving over WS before the HTTP response returns
    useChat.getState().onEvent('chat.started', {
      conversation_id: 'conv_1',
      conversation_title: 'Sales Question',
      user_message_id: 'msg_u1',
      user_text: body.text,
      attachments: ['sales.csv'],
      message_id: 'msg_a1',
      model_id: 'coding',
      reason: 'Tools enabled'
    })
    return {
      status: 202,
      body: {
        conversation_id: 'conv_1',
        conversation_title: 'Sales Question',
        user_message_id: 'msg_u1',
        user_text: body.text,
        attachments: ['sales.csv'],
        message_id: 'msg_a1',
        model_id: 'coding',
        reason: 'Tools enabled'
      }
    }
  })

  const ok = await useChat.getState().send('Analyse sales.csv', [{ name: 'sales.csv', content: 'a,b\n1,2\n' }])
  assert.equal(ok, true)
  // ensureMessages must not duplicate user/assistant messages when HTTP resolves after chat.started
  assert.equal(useChat.getState().messages.length, 2)
  assert.equal(useChat.getState().activeMessageId, 'msg_a1')
  assert.equal(useChat.getState().conversationId, 'conv_1')

  // Switching status
  useChat.getState().onEvent('chat.status', { message_id: 'msg_a1', model_id: 'coding', evicted: ['small'] })
  assert.deepEqual(useChat.getState().switching, { messageId: 'msg_a1', modelId: 'coding', evicted: ['small'] })

  // Tool start + completion upsert
  useChat.getState().onEvent('chat.tool', {
    message_id: 'msg_a1',
    call: { id: 'tc_1', name: 'inspect_table', title: 'Inspecting sales.csv', args: { path: 'sales.csv' }, status: 'running' }
  })
  useChat.getState().onEvent('chat.tool', {
    message_id: 'msg_a1',
    call: { id: 'tc_1', name: 'inspect_table', title: 'Inspecting sales.csv', args: { path: 'sales.csv' }, status: 'ok', preview: '1 row', duration_ms: 12 }
  })
  assert.equal(useChat.getState().messages[1].tool_calls.length, 1)
  assert.equal(useChat.getState().messages[1].tool_calls[0].status, 'ok')

  // Streaming deltas + liveTokensPerSecond
  useChat.getState().onEvent('chat.delta', { message_id: 'msg_a1', content: 'Hello ', reasoning: 'Thinking...' })
  h.advanceClock(200)
  useChat.getState().onEvent('chat.delta', { message_id: 'msg_a1', content: 'world!', reasoning: '' })
  assert.equal(useChat.getState().messages[1].content, 'Hello world!')
  assert.equal(useChat.getState().messages[1].reasoning, 'Thinking...')
  assert.ok(liveTokensPerSecond() > 0)

  // Completion clears active state & updates lastStats
  h.mockRoute('GET', '/api/conversations', {
    conversations: [{ id: 'conv_1', title: 'Sales Question', kind: 'chat', project: 'proj_1', created_at: 1, updated_at: 2, message_count: 2, last_model: 'coding', preview: 'Hello world!' }]
  })
  useChat.getState().onEvent('chat.done', {
    message_id: 'msg_a1',
    status: 'complete',
    stats: { ttft_ms: 42, tok_s: 95.5, completion_tokens: 10 }
  })
  await h.tick(0)

  assert.equal(useChat.getState().activeMessageId, null)
  assert.equal(useChat.getState().switching, null)
  assert.equal(useChat.getState().lastStats.ttft_ms, 42)
  assert.equal(useChat.getState().messages[1].status, 'complete')
  assert.equal(useChat.getState().conversations.length, 1)

  // Rename & remove
  h.mockRoute('PATCH', '/api/conversations/conv_1', { id: 'conv_1', title: 'Renamed Chat' })
  await useChat.getState().rename('Renamed Chat')
  assert.equal(useChat.getState().title, 'Renamed Chat')

  h.mockRoute('DELETE', '/api/conversations/conv_1', { deleted: 'conv_1' })
  await useChat.getState().remove('conv_1')
  assert.equal(useChat.getState().conversationId, null)
  assert.equal(useChat.getState().conversations.length, 0)

  // sendImage routes to /api/images/chat
  h.mockRoute('POST', '/api/images/chat', ({ body }) => ({
    status: 202,
    body: { conversation_id: 'conv_img', conversation_title: 'Logo', user_message_id: 'mu', user_text: body.text, attachments: [], message_id: 'ma', model_id: 'sd-turbo', reason: 'image' }
  }))
  assert.equal(await useChat.getState().sendImage('red fox logo', { model: 'sd-turbo', width: 512, height: 512 }), true)
  assert.equal(useChat.getState().activeMessageId, 'ma')

  h.mockRoute('POST', '/api/chat/cancel?message_id=ma', { cancelled: true })
  await useChat.getState().cancel()
  assert.ok(h.requests.some((r) => r.method === 'POST' && r.path === '/api/chat/cancel?message_id=ma'))
  h.cleanup()
})

test('liveRuns reduces run, step, route, log, checkpoint, and openTask transitions', async () => {
  const h = createStoreHarness()
  h.setupDefaultRoutes()

  const { startRun, stopRun, retryRun, answerCheckpoint, openTask, onRunEvent, resetForLive } = h.loadModule('store/liveRuns.ts')
  const { useRun } = h.loadModule('store/run.ts')
  const { useProjects } = h.loadModule('store/projects.ts')

  resetForLive()
  useProjects.getState().setActive('proj_sales')

  const baseWireRun = {
    id: 'run_42',
    conversation_id: 'conv_task_42',
    message_id: 'msg_run_42',
    prompt: 'Build quarterly brief',
    title: 'Build quarterly brief',
    steps: [],
    status: 'planning',
    approvals: true,
    error: null,
    final: '',
    plan_s: null,
    created_at: 1000,
    finished_at: null
  }

  h.mockRoute('POST', '/api/runs', {
    status: 202,
    body: { run: baseWireRun, user_message_id: 'msg_u42' }
  })
  assert.equal(await startRun('Build quarterly brief'), true)
  assert.equal(useRun.getState().activeRunId, 'run_42')
  assert.equal(useRun.getState().runs.run_42.live, true)

  // Planned with 2 steps
  onRunEvent('run.planned', {
    run: {
      ...baseWireRun,
      status: 'running',
      plan_s: 1.2,
      steps: [
        { id: 's1', title: 'Inspect', short: 'Inspect', agent: 'data', instructions: 'Inspect', depends_on: [], checkpoint: false, status: 'running', model_id: 'coding', output: '', tool_calls: [], files: [], files_abs: [], error: null, warning: null, tokens: 0, started_at: 1002, finished_at: null },
        { id: 's2', title: 'Write', short: 'Write', agent: 'writing', instructions: 'Write', depends_on: ['s1'], checkpoint: true, status: 'pending', model_id: null, output: '', tool_calls: [], files: [], files_abs: [], error: null, warning: null, tokens: 0, started_at: null, finished_at: null }
      ]
    }
  })
  assert.match(useRun.getState().messages[1].content, /2 steps with 2 agents/)

  // Routing decision + step streaming + tool + log
  onRunEvent('route.decided', {
    id: 'rd_1', run_id: 'run_42', time: '10:00:02', step: 's1', agent: 'data', model_id: 'coding',
    reason: 'Best fit', candidates: [{ model_id: 'coding', score: 0.9, est_s: 4.1, switches: 1, own: true }],
    router: 'adaptive', switch_s: 1.8, evicted: [{ model_id: 'small', why: 'vram' }]
  })
  assert.equal(useRun.getState().decisions[0].evicted[0].modelId, 'small')

  onRunEvent('step.delta', { run_id: 'run_42', step_id: 's1', content: 'Found 20 rows.' })
  onRunEvent('step.tool', { run_id: 'run_42', step_id: 's1', call: { id: 'st_1', name: 'inspect_table', title: 'Inspect', args: {}, status: 'ok' } })
  onRunEvent('run.log', { time: '10:00:05', level: 'ok', source: 'Data', msg: 'Step s1 done' })
  assert.equal(useRun.getState().runs.run_42.steps[0].output, 'Found 20 rows.')
  assert.equal(useRun.getState().runs.run_42.steps[0].toolCalls.length, 1)
  assert.equal(useRun.getState().logs.length, 1)

  // Checkpoint approval & stop/retry calls
  h.mockRoute('POST', '/api/runs/run_42/steps/s2/checkpoint', { approved: true })
  await answerCheckpoint('run_42', 's2', true)
  h.mockRoute('POST', '/api/runs/run_42/stop', { stopped: true })
  await stopRun('run_42')
  h.mockRoute('POST', '/api/runs/run_42/retry', { ...baseWireRun, status: 'running' })
  await retryRun('run_42')

  // Run done populates artifacts & final message
  onRunEvent('run.done', {
    run: {
      ...baseWireRun,
      status: 'done',
      final: 'Brief written to brief.md.',
      finished_at: 1020,
      steps: [
        { id: 's1', title: 'Inspect', short: 'Inspect', agent: 'data', instructions: 'Inspect', depends_on: [], checkpoint: false, status: 'done', model_id: 'coding', output: 'ok', tool_calls: [], files: [], files_abs: [], error: null, warning: null, tokens: 120, started_at: 1002, finished_at: 1010 },
        { id: 's2', title: 'Write', short: 'Write', agent: 'writing', instructions: 'Write', depends_on: ['s1'], checkpoint: true, status: 'done', model_id: 'coding', output: 'saved', tool_calls: [], files: ['brief.md'], files_abs: ['/workspace/brief.md'], error: null, warning: null, tokens: 200, started_at: 1011, finished_at: 1019 }
      ]
    }
  })
  assert.equal(useRun.getState().runs.run_42.artifacts[0].name, 'brief.md')
  assert.equal(useRun.getState().messages.at(-1).id, 'final-run_42')

  // openTask restores historical task run
  h.mockRoute('GET', '/api/conversations/conv_hist', {
    project: null,
    messages: [
      { id: 'hu1', role: 'user', content: 'Old task', created_at: 500 },
      { id: 'ha1', role: 'assistant', content: 'Old plan', created_at: 501 }
    ],
    runs: [{
      ...baseWireRun,
      id: 'run_hist',
      conversation_id: 'conv_hist',
      message_id: 'ha1',
      status: 'done',
      final: 'Archived result',
      finished_at: 520,
      routes: [{ id: 'rd_h', run_id: 'run_hist', time: '09:00', step: 's1', agent: 'data', model_id: 'small', reason: 'fast', candidates: [] }],
      steps: [{ id: 's1', title: 'Read', short: 'Read', agent: 'data', instructions: 'Read', depends_on: [], checkpoint: false, status: 'done', model_id: 'small', output: '', tool_calls: [], files: [], files_abs: [], error: null, warning: null, tokens: 50, started_at: 502, finished_at: 519 }]
    }]
  })
  await openTask('conv_hist')
  assert.equal(useRun.getState().mode, 'autonomous')
  assert.equal(useRun.getState().activeRunId, 'run_hist')
  assert.equal(useRun.getState().decisions[0].id, 'rd_h')
  h.cleanup()
})

test('models store handles refresh, load/unload, configure, import, download, and profile events', async () => {
  const h = createStoreHarness()
  h.setupDefaultRoutes()

  const sampleModel = {
    id: 'small', name: 'Qwen3 1.7B', file: 'small.gguf', configured: true, installed: true,
    state: 'on-demand', error: null, size_gb: 1.7, ctx: 8192, caps: ['fast'], params: '1.7B',
    quant: 'Q8_0', architecture: 'qwen3', ctx_train: 32768, layers: 28, kv_values_per_token: 448,
    overrides: {}, source: null, vram_gb: 2.5, vram_source: 'measured', profile: null, profiling: false, download: null
  }
  h.mockRoute('GET', '/api/models', { models: [sampleModel], runtime: null, budget_gb: 8, committed_gb: 0 })
  h.mockRoute('GET', '/api/catalog', { models: [{ id: 'qwen3-4b', name: 'Qwen3 4B', publisher: 'Qwen', params: '4B', quant: 'Q4_K_M', repo: 'Qwen/Qwen3-4B-GGUF', file: 'q4.gguf', size_gb: 2.5, ctx: 32768, caps: ['code'], installed: false, download: null }] })

  const { useModels, liveModelLabel } = h.loadModule('store/models.ts')
  const { useApp } = h.loadModule('store/app.ts')

  await useModels.getState().refresh()
  await useModels.getState().refreshCatalog()
  assert.equal(liveModelLabel(useModels.getState().models[0]), 'Qwen3 1.7B')
  assert.equal(liveModelLabel({ name: 'Qwen3 Mini', params: '1.7B' }), 'Qwen3 Mini (1.7B)')

  h.mockRoute('POST', '/api/models/small/load', { load_s: 1.4 })
  await useModels.getState().load('small')
  assert.equal(useModels.getState().pending.small, undefined)
  assert.ok(useApp.getState().toasts.some((t) => t.msg.includes('loaded in 1.4s')))

  h.mockRoute('PUT', '/api/models/small/config', { ...sampleModel, ctx: 16384 })
  await useModels.getState().configure('small', { ctx: 16384 })
  assert.equal(useModels.getState().models[0].ctx, 16384)

  // Event reductions
  useModels.getState().onEvent('model.state', { id: 'small', state: 'loaded', error: null })
  assert.equal(useModels.getState().models[0].state, 'loaded')

  useModels.getState().onEvent('model.profiling', { id: 'small', active: true })
  assert.equal(useModels.getState().models[0].profiling, true)

  useModels.getState().onEvent('model.profile', {
    id: 'small',
    profile: { load_s: 1.5, vram_gb: 2.4, ttft_ms: 55, tok_s: 140, prompt_tok_s: 1900, ctx: 16384, runtime_build: 'b12844', measured_at: 10 }
  })
  useModels.getState().onEvent('model.download', { key: 'catalog:qwen3-4b', file: 'q4.gguf', received: 50, total: 100, bytes_per_s: 10, status: 'running', error: null })
  assert.equal(useModels.getState().catalog[0].download.received, 50)
  useModels.getState().onEvent('model.download', { key: 'catalog:qwen3-4b', file: 'q4.gguf', received: 100, total: 100, bytes_per_s: 10, status: 'done', error: null })
  assert.equal(useModels.getState().catalog[0].download, null)

  useModels.getState().onEvent('model.evicted', { id: 'small', reason: 'VRAM needed' })
  assert.ok(useApp.getState().toasts.some((t) => t.tone === 'error' && t.msg.includes('VRAM needed')))

  await h.tick(200)
  h.cleanup()
})

test('projects, tools, images, assistant, resources, and settings stores handle live state & events', async () => {
  const h = createStoreHarness()
  h.setupDefaultRoutes()

  // Pre-seed stale activeProject in localStorage to verify refresh() prunes it
  h.storage.set('orqis.activeProject', 'proj_missing')

  const { useProjects, projectFiles, projectArtifacts } = h.loadModule('store/projects.ts')
  const { useTools } = h.loadModule('store/tools.ts')
  const { useImages, sizeFor } = h.loadModule('store/images.ts')
  const { useAssistant } = h.loadModule('store/assistant.ts')
  const { useResources, fmt, HISTORY_LEN } = h.loadModule('store/resources.ts')
  const { useEngineSettings } = h.loadModule('store/settings.ts')
  const { useChat } = h.loadModule('store/chat.ts')
  const { useApp } = h.loadModule('store/app.ts')

  // 1. Projects
  const proj = { id: 'proj_sales', name: 'Sales', folder: '/sales', folder_exists: true, folder_mode: 'readwrite', description: '', instructions: '', memory: [], conversation_count: 1, created_at: 1, updated_at: 2 }
  h.mockRoute('GET', '/api/projects', { projects: [proj] })
  await useProjects.getState().refresh()
  assert.equal(useProjects.getState().loaded, true)
  assert.equal(useProjects.getState().activeId, null)

  h.mockRoute('POST', '/api/projects', { status: 201, body: { ...proj, id: 'proj_new', name: 'New' } })
  const created = await useProjects.getState().create({ name: 'New', mode: 'readwrite' })
  assert.equal(created.id, 'proj_new')
  useProjects.getState().setActive('proj_sales')
  assert.equal(h.storage.get('orqis.activeProject'), 'proj_sales')

  h.mockRoute('GET', '/api/projects/proj_sales/files', { folder: '/sales', tree: [{ name: 'a.csv', type: 'file' }], truncated: false })
  assert.equal((await projectFiles('proj_sales')).tree[0].name, 'a.csv')
  h.mockRoute('GET', '/api/projects/proj_sales/artifacts', { artifacts: [{ path: '/sales/out.md', name: 'out.md', exists: true, size: 12, task: 't', agent: 'writing', run_id: 'r1', conversation_id: 'c1', created_at: 1 }] })
  assert.equal((await projectArtifacts('proj_sales')).length, 1)

  // 2. Tools & approvals
  useTools.getState().onEvent('approval.requested', { id: 'ap_1', tool: 'write_file', group: 'fs.write', title: 'Write file', detail: 'out.md', context: {}, created_at: 10 })
  assert.equal(useTools.getState().approvals.length, 1)
  h.mockRoute('POST', '/api/approvals/ap_1', { id: 'ap_1', approved: true })
  await useTools.getState().answer('ap_1', true, true)
  assert.equal(useTools.getState().approvals.length, 0)

  useTools.getState().onEvent('tool.activity', { id: 'act_1', name: 'read_file', group: 'fs.read', title: 'Read', status: 'ok', error: null, preview: 'ok', duration_ms: 4, snapshot: null, files: [], files_abs: [], approval: null, started_at: 11 })
  useTools.getState().onEvent('tools.sandbox', { line: 'Installed numpy', done: true, ok: true })
  assert.equal(useTools.getState().activity[0].id, 'act_1')
  assert.equal(useTools.getState().sandboxLog[0], 'Installed numpy')

  // 3. Images
  assert.deepEqual(sizeFor('landscape', { width: 512 }), { w: 768, h: 512 })
  assert.deepEqual(sizeFor('landscape', { width: 1024 }), { w: 1216, h: 832 })

  await useImages.getState().refresh()
  h.mockRoute('GET', '/api/images/gallery?project=proj_sales', { images: [] })
  await useImages.getState().refreshGallery()
  assert.equal(useImages.getState().galleryProject, 'proj_sales')

  useImages.getState().onEvent('image.started', { id: 'job_1', model: 'sd-turbo', owner: 'page', count: 1, index: 0, step: 0, steps: 4, prompt: 'fox', started_at: 1 })
  useImages.getState().onEvent('image.progress', { id: 'job_1', model: 'sd-turbo', owner: 'page', count: 1, index: 0, step: 2, steps: 4, prompt: 'fox', started_at: 1, phase: 'generating' })
  assert.equal(useImages.getState().status.active.step, 2)
  useImages.getState().onEvent('image.created', { id: 'img_1', path: '/sales/fox.png', prompt: 'fox', negative_prompt: '', model: 'sd-turbo', model_name: 'SD-Turbo', width: 512, height: 512, steps: 4, guidance: 0, seed: 1, load_s: 1, generate_s: 1, device: 'CPU', source: 'page', created_at: 2, project_id: 'proj_sales' })
  assert.equal(useImages.getState().gallery[0].id, 'img_1')
  useImages.getState().onEvent('image.done', { id: 'job_1', status: 'error', error: 'Out of memory' })
  assert.equal(useImages.getState().status.active, null)
  assert.equal(useImages.getState().lastError, 'Out of memory')

  // 4. Assistant
  await useAssistant.getState().refresh()
  h.mockRoute('POST', '/api/assistant/start', { session_id: 'sess_1', audio_token: '', conversation_id: 'conv_asst' })
  h.mockRoute('POST', '/api/assistant/turn', { status: 202, body: { conversation_id: 'conv_asst', message_id: 'ma', turn_id: 't1', session_id: 'sess_1' } })
  assert.equal(await useAssistant.getState().send('Open notepad'), true)

  useAssistant.getState().onEvent('assistant.started', {
    conversation_id: 'conv_asst',
    turn_id: 't1',
    user: { id: 'u1', conversation_id: 'conv_asst', role: 'user', content: 'Open notepad', reasoning: '', model_id: null, route_reason: null, status: 'complete', error: null, stats: null, attachments: null, created_at: 1 },
    reply: { id: 'r1', conversation_id: 'conv_asst', role: 'assistant', content: '', reasoning: '', model_id: 'assistant', route_reason: 'assistant', status: 'streaming', error: null, stats: null, attachments: null, created_at: 2 }
  })
  useAssistant.getState().onEvent('assistant.tool', { message_id: 'r1', call: { id: 'ac_1', name: 'desktop_launch', title: 'Launch', args: {}, status: 'ok' } })
  useAssistant.getState().onEvent('assistant.delta', { message_id: 'r1', content: 'Opened ' })
  useAssistant.getState().onEvent('assistant.done', { message_id: 'r1', content: 'Opened Notepad.', status: 'complete', error: null, stats: { tok_s: 45 } })
  useAssistant.getState().onEvent('assistant.state', { state: 'off', error: null, session_id: null, turn_id: '', voice: false, muted: false })
  assert.equal(useAssistant.getState().status.messages[1].content, 'Opened Notepad.')
  assert.equal(useAssistant.getState().status.messages[1].tool_calls.length, 1)
  assert.equal(h.overlayCalls.at(-1), false)

  // 5. Resources
  assert.equal(fmt(null), 'n/a')
  assert.equal(fmt(3.456, 1, ' GB'), '3.5 GB')
  useResources.getState().ingestHistory([
    { ts: 1, cpu_percent: 10, ram_used_gb: 12, ram_total_gb: 32, gpu_util_percent: null, vram_used_gb: null, vram_total_gb: null, gpu_temp_c: null, gpu_power_w: null, cpu_temp_c: 48, gpu_processes: [] }
  ])
  assert.equal(useResources.getState().history.cpu.length, HISTORY_LEN)
  assert.equal(useResources.getState().gpu, null)

  useChat.getState().onEvent('chat.started', {
    conversation_id: 'conv_res',
    conversation_title: 'Speed test',
    user_message_id: 'mu_res',
    user_text: 'hi',
    attachments: [],
    message_id: 'msg_live',
    model_id: 'small',
    reason: 'fast'
  })
  useChat.getState().onEvent('chat.delta', { message_id: 'msg_live', content: 'x'.repeat(70), reasoning: '' })
  useChat.setState({ lastStats: { ttft_ms: 88 } })
  useResources.getState().ingest({
    ts: 2, cpu_percent: 33, ram_used_gb: 14, ram_total_gb: 32,
    gpu_util_percent: 64, vram_used_gb: 3.2, vram_total_gb: 8.0,
    gpu_temp_c: 59, gpu_power_w: 44.5, cpu_temp_c: 55, gpu_processes: [{ pid: 99, name: 'llama-server', vram_mb: 3200 }]
  })
  assert.equal(useResources.getState().cpu, 33)
  assert.equal(useResources.getState().ttftMs, 88)
  assert.ok(useResources.getState().tokS > 0)

  // 6. Engine settings debounced coalescing
  await useEngineSettings.getState().refresh()
  h.mockRoute('PUT', '/api/settings', ({ body }) => ({
    vram_budget_gb: body.vram_budget_gb ?? 8.0,
    vram_ceiling_gb: 7.4,
    ram_budget_gb: 32.0,
    threads: body.threads ?? 8,
    batch_size: 512,
    gpu_layers: 99,
    flash_attn: true,
    provider: 'llama_cpp',
    restart_required: false,
    customised: ['vram_budget_gb', 'threads']
  }))
  void useEngineSettings.getState().update({ vram_budget_gb: 6.0 })
  void useEngineSettings.getState().update({ threads: 12 })
  // Optimistic update applied before debounce timer fires
  assert.equal(useEngineSettings.getState().settings.threads, 12)
  await h.tick(400)

  const putReqs = h.requests.filter((r) => r.method === 'PUT' && r.pathname === '/api/settings')
  assert.equal(putReqs.length, 1)
  assert.deepEqual(putReqs[0].body, { vram_budget_gb: 6.0, threads: 12 })
  assert.equal(useApp.getState().settings.vramLimit, 6.0)

  h.cleanup()
})
