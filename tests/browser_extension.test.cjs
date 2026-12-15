const { describe, test } = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')

const root = path.resolve(__dirname, '..')
const backgroundSource = fs.readFileSync(path.join(root, 'apps/browser-extension/background.js'), 'utf8')

function makeFakePngBase64(width = 1280, height = 720) {
  const buf = Buffer.alloc(36)
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(buf, 0)
  buf.writeUInt32BE(13, 8)
  buf.write('IHDR', 12, 'ascii')
  buf.writeUInt32BE(width, 16)
  buf.writeUInt32BE(height, 20)
  return buf.toString('base64')
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i++) {
    await Promise.resolve()
  }
}

function createExtensionHarness(options = {}) {
  const storage = new Map(Object.entries(options.initialStorage || {}))
  const tabs = new Map((options.tabs || []).map(t => [t.id, { ...t }]))
  let nextTabId = 100
  const sockets = []
  const debuggerCalls = []
  const attachedTabs = new Set()
  const detachedCalls = []
  const createdTabs = []
  const updatedTabs = []
  const updatedWindows = []
  const alarmsCreated = []

  const messageListeners = []
  const startupListeners = []
  const alarmListeners = []
  const detachListeners = []
  const debuggerEventListeners = []

  let now = options.now ?? 1_700_000_000_000
  let nextTimerId = 1
  const timers = new Map()

  const axNodesByTab = new Map(Object.entries(options.axNodesByTab || {}).map(([k, v]) => [Number(k), v]))
  const domNodesByTab = new Map(Object.entries(options.domNodesByTab || {}).map(([k, v]) => [Number(k), v]))
  const boxModelsByTab = new Map(Object.entries(options.boxModelsByTab || {}).map(([k, v]) => [Number(k), v]))
  const screenshot = {
    width: options.screenshot?.width ?? 1280,
    height: options.screenshot?.height ?? 720,
    viewportWidth: options.screenshot?.viewportWidth ?? 640,
    viewportHeight: options.screenshot?.viewportHeight ?? 360,
    deviceScale: options.screenshot?.deviceScale ?? 2,
  }

  function scheduleTimer(callback, delay, interval = false) {
    const id = nextTimerId++
    const ms = Math.max(0, Number(delay) || 0)
    timers.set(id, { id, at: now + ms, ms, interval, callback })
    return id
  }

  function cancelTimer(id) {
    timers.delete(id)
  }

  async function tick(durationMs) {
    const end = now + durationMs
    for (;;) {
      const next = [...timers.values()]
        .filter(t => t.at <= end)
        .sort((a, b) => a.at - b.at || a.id - b.id)[0]
      if (!next) break
      now = next.at
      if (next.interval) {
        next.at = now + Math.max(1, next.ms)
      } else {
        timers.delete(next.id)
      }
      next.callback()
      await flushMicrotasks()
    }
    now = end
  }

  class MockWebSocket {
    static CONNECTING = 0
    static OPEN = 1
    static CLOSING = 2
    static CLOSED = 3

    constructor(url) {
      this.url = url
      this.readyState = MockWebSocket.CONNECTING
      this.sent = []
      this.closed = false
      this.onopen = null
      this.onmessage = null
      this.onclose = null
      this.onerror = null
      sockets.push(this)
    }

    send(data) {
      this.sent.push(data)
    }

    close(code = 1000) {
      this.readyState = MockWebSocket.CLOSED
      this.closed = true
      return this.onclose?.({ code })
    }

    open() {
      this.readyState = MockWebSocket.OPEN
      return this.onopen?.()
    }

    async receive(payload) {
      const raw = typeof payload === 'string' ? payload : JSON.stringify(payload)
      await this.onmessage?.({ data: raw })
    }

    async serverClose(code = 1000) {
      this.readyState = MockWebSocket.CLOSED
      this.closed = true
      await this.onclose?.({ code })
    }

    triggerError() {
      this.onerror?.(new Error('WebSocket error'))
    }
  }

  const chrome = {
    runtime: {
      onMessage: {
        addListener: fn => messageListeners.push(fn),
      },
      onStartup: {
        addListener: fn => startupListeners.push(fn),
      },
    },
    storage: {
      local: {
        get: async keys => {
          if (keys == null) return Object.fromEntries(storage.entries())
          if (typeof keys === 'string') {
            return storage.has(keys) ? { [keys]: storage.get(keys) } : {}
          }
          if (Array.isArray(keys)) {
            const out = {}
            for (const key of keys) {
              if (storage.has(key)) out[key] = storage.get(key)
            }
            return out
          }
          const out = { ...keys }
          for (const key of Object.keys(keys)) {
            if (storage.has(key)) out[key] = storage.get(key)
          }
          return out
        },
        set: async items => {
          for (const [key, value] of Object.entries(items)) {
            storage.set(key, structuredClone(value))
          }
        },
        remove: async keys => {
          for (const key of Array.isArray(keys) ? keys : [keys]) {
            storage.delete(key)
          }
        },
      },
    },
    tabs: {
      get: async tabId => {
        const value = tabs.get(tabId)
        if (!value) throw new Error(`No tab with id: ${tabId}`)
        return { ...value }
      },
      create: async createProps => {
        const tab = {
          id: ++nextTabId,
          windowId: 1,
          title: createProps.url,
          url: createProps.url,
          active: Boolean(createProps.active),
          incognito: false,
        }
        tabs.set(tab.id, tab)
        createdTabs.push(structuredClone(createProps))
        return { ...tab }
      },
      query: async () => [...tabs.values()].map(t => ({ ...t })),
      update: async (tabId, props) => {
        const existing = tabs.get(tabId)
        if (!existing) throw new Error(`No tab with id: ${tabId}`)
        Object.assign(existing, structuredClone(props))
        updatedTabs.push({ tabId, props: structuredClone(props) })
        return { ...existing }
      },
    },
    windows: {
      update: async (windowId, props) => {
        const cloned = structuredClone(props)
        updatedWindows.push({ windowId, props: cloned })
        return { id: windowId, ...cloned }
      },
    },
    alarms: {
      create: (name, info) => alarmsCreated.push({ name, info: structuredClone(info) }),
      onAlarm: {
        addListener: fn => alarmListeners.push(fn),
      },
    },
    scripting: {
      executeScript: async () => {
        throw new Error('chrome.scripting must not be invoked')
      },
    },
    debugger: {
      attach: async ({ tabId }, version) => {
        assert.equal(version, '1.3')
        attachedTabs.add(tabId)
      },
      detach: async ({ tabId }) => {
        attachedTabs.delete(tabId)
        detachedCalls.push(tabId)
      },
      sendCommand: async ({ tabId }, method, params = {}) => {
        const clonedParams = structuredClone(params)
        debuggerCalls.push({ tabId, method, params: clonedParams })
        if (method === 'Page.enable' || method === 'Accessibility.enable' || method === 'DOM.enable') {
          return {}
        }
        if (method === 'Accessibility.getFullAXTree') {
          return { nodes: axNodesByTab.get(tabId) || [] }
        }
        if (method === 'Accessibility.getPartialAXTree') {
          const nodes = (axNodesByTab.get(tabId) || []).filter(n => n.backendDOMNodeId === params.backendNodeId)
          return { nodes }
        }
        if (method === 'DOM.describeNode') {
          const dom = (domNodesByTab.get(tabId) || {})[params.backendNodeId]
          if (!dom) throw new Error('Node not found')
          return { node: dom }
        }
        if (method === 'DOM.getBoxModel') {
          const content = (boxModelsByTab.get(tabId) || {})[params.backendNodeId] || [10, 20, 110, 20, 110, 60, 10, 60]
          return { model: { content } }
        }
        if (method === 'DOM.focus' || method === 'Input.dispatchMouseEvent' || method === 'Input.dispatchKeyEvent' || method === 'Input.insertText') {
          return {}
        }
        if (method === 'Page.getLayoutMetrics') {
          return {
            cssVisualViewport: {
              pageX: 0,
              pageY: 0,
              clientWidth: screenshot.viewportWidth,
              clientHeight: screenshot.viewportHeight,
            },
          }
        }
        if (method === 'Runtime.evaluate') {
          assert.equal(params.expression, 'window.devicePixelRatio')
          return { result: { value: screenshot.deviceScale } }
        }
        if (method === 'Page.captureScreenshot') {
          return { data: makeFakePngBase64(screenshot.width, screenshot.height) }
        }
        throw new Error(`Unexpected CDP command: ${method}`)
      },
      onDetach: {
        addListener: fn => detachListeners.push(fn),
      },
      onEvent: {
        addListener: fn => debuggerEventListeners.push(fn),
      },
    },
  }

  class MockDate extends Date {
    static now() {
      return now
    }
  }

  const context = {
    chrome,
    WebSocket: MockWebSocket,
    URL,
    atob,
    crypto,
    navigator: { userAgent: options.userAgent || 'Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36' },
    Date: MockDate,
    setTimeout: (fn, delay) => scheduleTimer(fn, delay, false),
    clearTimeout: cancelTimer,
    setInterval: (fn, delay) => scheduleTimer(fn, delay, true),
    clearInterval: cancelTimer,
    console,
  }

  vm.runInNewContext(backgroundSource, context)

  return {
    storage,
    tabs,
    sockets,
    debuggerCalls,
    attachedTabs,
    detachedCalls,
    createdTabs,
    updatedTabs,
    updatedWindows,
    alarmsCreated,
    timers,
    axNodesByTab,
    domNodesByTab,
    boxModelsByTab,
    advanceTime(ms) {
      now += ms
    },
    tick,
    async sendRuntimeMessage(message) {
      return await new Promise((resolve, reject) => {
        for (const listener of messageListeners) {
          let responded = false
          const ret = listener(message, {}, response => {
            responded = true
            resolve(structuredClone(response))
          })
          if (ret === true || responded) return
        }
        reject(new Error('No message listener handled message'))
      })
    },
    async fireAlarm(alarm = { name: 'orqis-reconnect' }) {
      for (const fn of alarmListeners) await fn(alarm)
      await flushMicrotasks()
    },
    async fireStartup() {
      for (const fn of startupListeners) await fn()
      await flushMicrotasks()
    },
    fireDebuggerDetach(tabId) {
      attachedTabs.delete(tabId)
      for (const fn of detachListeners) fn({ tabId })
    },
    fireDebuggerEvent(tabId, method, params = {}) {
      for (const fn of debuggerEventListeners) fn({ tabId }, method, params)
    },
    async pairConnected(address = 'http://127.0.0.1:8765', code = '123456', token = 'tok-initial') {
      const pending = this.sendRuntimeMessage({ type: 'pair', address, code })
      await flushMicrotasks()
      const ws = sockets.at(-1)
      ws.open()
      await ws.receive({ type: 'connected', token })
      const res = await pending
      assert.deepEqual(res, { connected: true })
      return ws
    },
    async sendRpc(ws, payload) {
      const countBefore = ws.sent.length
      await ws.receive(payload)
      assert.ok(ws.sent.length > countBefore, `Expected WebSocket reply for ${JSON.stringify(payload)}`)
      return JSON.parse(ws.sent.at(-1))
    },
  }
}

function makeInspectFixture(tabId = 1, extra = {}) {
  const {
    tabs: extraTabs = [],
    axNodesByTab = {},
    domNodesByTab = {},
    boxModelsByTab = {},
    ...restExtra
  } = extra
  const axNodes = [
    { ignored: true, role: { value: 'generic' }, name: { value: 'Hidden' } },
    { role: { value: 'StaticText' }, name: { value: 'Welcome to Orqis' } },
    { role: { value: 'textbox' }, name: { value: 'Email' }, backendDOMNodeId: 11 },
    { role: { value: 'textbox' }, name: { value: 'Password' }, backendDOMNodeId: 12 },
    { role: { value: 'button' }, name: { value: 'Sign in' }, backendDOMNodeId: 13 },
    { role: { value: 'link' }, name: { value: 'Docs' }, backendDOMNodeId: 14 },
  ]
  const domNodes = {
    11: { nodeName: 'INPUT', attributes: ['type', 'email'] },
    12: { nodeName: 'INPUT', attributes: ['type', 'password'] },
    13: { nodeName: 'BUTTON', attributes: [] },
    14: { nodeName: 'A', attributes: ['href', 'https://example.com/docs'] },
  }
  const boxModels = {
    11: [20, 40, 220, 40, 220, 80, 20, 80],
    13: [100, 200, 180, 200, 180, 240, 100, 240],
  }
  return {
    ...restExtra,
    tabs: [
      { id: tabId, windowId: 7, title: 'Example App', url: 'https://example.com/login', active: true, incognito: false },
      ...extraTabs,
    ],
    axNodesByTab: { [tabId]: axNodes, ...axNodesByTab },
    domNodesByTab: { [tabId]: domNodes, ...domNodesByTab },
    boxModelsByTab: { [tabId]: boxModels, ...boxModelsByTab },
  }
}

describe('apps/browser-extension/background.js', () => {
  test('pairing flow validates inputs, exchanges code for token, persists state, and sends heartbeats', async () => {
    const h = createExtensionHarness()
    assert.deepEqual(h.alarmsCreated, [{ name: 'orqis-reconnect', info: { periodInMinutes: 1 } }])
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), { connected: false, error: '' })

    const badCode = await h.sendRuntimeMessage({ type: 'pair', address: 'http://127.0.0.1:8765', code: '123' })
    assert.equal(badCode.error, 'Enter the six-digit pairing code')

    for (const badAddr of [
      'https://127.0.0.1:8765',
      'http://192.168.1.50:8765',
      'http://user:pass@127.0.0.1:8765',
    ]) {
      const res = await h.sendRuntimeMessage({ type: 'pair', address: badAddr, code: '123456' })
      assert.equal(res.error, 'Engine address must be http://127.0.0.1 with the local engine port')
    }
    assert.equal(h.sockets.length, 0)

    const pairPromise = h.sendRuntimeMessage({ type: 'pair', address: 'http://127.0.0.1:8765/extra', code: '482910' })
    await flushMicrotasks()
    assert.equal(h.sockets.length, 1)
    const ws = h.sockets[0]
    assert.equal(ws.url, 'ws://127.0.0.1:8765/ws/assistant/browser')

    ws.open()
    assert.deepEqual(JSON.parse(ws.sent[0]), { code: '482910', name: 'Google Chrome' })

    await ws.receive({ type: 'connected', token: 'tok-paired-123' })
    assert.deepEqual(await pairPromise, { connected: true })
    assert.equal(h.storage.get('address'), 'http://127.0.0.1:8765')
    assert.equal(h.storage.get('token'), 'tok-paired-123')
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), { connected: true, error: '' })

    await h.tick(20000)
    assert.deepEqual(JSON.parse(ws.sent.at(-1)), { type: 'ping' })

    // Edge user-agent detection
    const edgeHarness = createExtensionHarness({ userAgent: 'Mozilla/5.0 Chrome/130.0.0.0 Edg/130.0.0.0' })
    const edgePair = edgeHarness.sendRuntimeMessage({ type: 'pair', address: 'http://127.0.0.1:8765', code: '654321' })
    await flushMicrotasks()
    edgeHarness.sockets[0].open()
    assert.equal(JSON.parse(edgeHarness.sockets[0].sent[0]).name, 'Microsoft Edge')
    await edgeHarness.sockets[0].receive({ type: 'connected', token: 'tok-edge' })
    assert.deepEqual(await edgePair, { connected: true })
  })

  test('reconnect flow uses stored token, recovers after transient disconnect, and supports manual disconnect', async () => {
    const h = createExtensionHarness({
      initialStorage: { address: 'http://127.0.0.1:8765', token: 'tok-saved' },
      tabs: [{ id: 1, windowId: 1, title: 'App', url: 'https://example.com', active: true, incognito: false }],
    })
    await flushMicrotasks()
    assert.equal(h.sockets.length, 1)
    const ws1 = h.sockets[0]
    ws1.open()
    assert.deepEqual(JSON.parse(ws1.sent[0]), { token: 'tok-saved', name: 'Google Chrome' })

    await ws1.receive({ type: 'connected', token: 'tok-rotated' })
    assert.equal(h.storage.get('token'), 'tok-rotated')
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), { connected: true, error: '' })

    // Attach a tab, then simulate a transient drop (1006): detaches debuggers and schedules 3s retry.
    await h.sendRpc(ws1, { id: 'nav-1', op: 'navigate', tab_id: 1, url: 'https://example.com/next' })
    assert.ok(h.attachedTabs.has(1))

    ws1.triggerError()
    await ws1.serverClose(1006)
    assert.deepEqual(h.detachedCalls, [1])
    assert.equal(h.attachedTabs.size, 0)
    assert.equal(h.storage.get('token'), 'tok-rotated')
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), {
      connected: false,
      error: 'Engine disconnected; reconnecting when available.',
    })

    await h.tick(3000)
    assert.equal(h.sockets.length, 2)
    const ws2 = h.sockets[1]
    ws2.open()
    assert.deepEqual(JSON.parse(ws2.sent[0]), { token: 'tok-rotated', name: 'Google Chrome' })
    await ws2.receive({ type: 'connected', token: 'tok-reconnected' })
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), { connected: true, error: '' })

    // Manual disconnect clears token, resets state, and stops future retries.
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'disconnect' }), { connected: false })
    assert.equal(h.storage.has('token'), false)
    assert.equal(ws2.closed, true)
    await h.tick(60000)
    assert.equal(h.sockets.length, 2)
  })

  test('close 1008 clears stored token, resets connected state, detaches debuggers, and does not auto-retry', async () => {
    // Case 1: Stored token rejected during reconnect
    const h = createExtensionHarness({
      initialStorage: { address: 'http://127.0.0.1:8765', token: 'tok-revoked' },
    })
    await flushMicrotasks()
    const ws = h.sockets[0]
    ws.open()
    await ws.serverClose(1008)

    assert.equal(h.storage.has('token'), false)
    assert.equal(h.storage.get('address'), 'http://127.0.0.1:8765')
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), {
      connected: false,
      error: 'Pairing was rejected. Generate a new code in Orqis.',
    })

    await h.tick(10000)
    await h.fireAlarm()
    await h.fireStartup()
    assert.equal(h.sockets.length, 1)

    // Case 2: Rejected pairing code
    const pairPromise = h.sendRuntimeMessage({ type: 'pair', address: 'http://127.0.0.1:8765', code: '000000' })
    await flushMicrotasks()
    const pairWs = h.sockets[1]
    pairWs.open()
    await pairWs.serverClose(1008)
    assert.deepEqual(await pairPromise, { error: 'Pairing was rejected. Generate a new code in Orqis.' })
    assert.equal(h.storage.has('token'), false)

    // Case 3: Active session revoked later with 1008
    const liveWs = await h.pairConnected('http://127.0.0.1:8765', '111222', 'tok-live')
    h.tabs.set(5, { id: 5, windowId: 1, title: 'T', url: 'https://example.com', active: true, incognito: false })
    await h.sendRpc(liveWs, { id: 'n', op: 'navigate', tab_id: 5, url: 'https://example.com/a' })
    assert.ok(h.attachedTabs.has(5))

    await liveWs.serverClose(1008)
    assert.equal(h.storage.has('token'), false)
    assert.deepEqual(h.detachedCalls, [5])
    assert.deepEqual(await h.sendRuntimeMessage({ type: 'status' }), {
      connected: false,
      error: 'Pairing was rejected. Generate a new code in Orqis.',
    })
  })

  test('RPC dispatch covers tabs, open, navigate, inspect, validate, click, fill, click_coordinate, scroll, and hotkey', async () => {
    const h = createExtensionHarness(
      makeInspectFixture(1, {
        tabs: [
          { id: 2, windowId: 7, title: 'Settings', url: 'chrome://settings', active: false, incognito: false },
          { id: 3, windowId: 8, title: 'Private', url: 'https://secret.example', active: false, incognito: true },
          { id: 4, windowId: 7, title: 'Local File', url: 'file:///tmp/a.html', active: false, incognito: false },
          { id: 5, windowId: 7, title: 'Blank', url: 'about:blank', active: false, incognito: false },
        ],
      }),
    )
    const ws = await h.pairConnected()

    // tabs: only ordinary HTTP/HTTPS non-incognito tabs
    const tabsRes = await h.sendRpc(ws, { id: 'rpc-tabs', op: 'tabs' })
    assert.deepEqual(tabsRes, {
      id: 'rpc-tabs',
      result: {
        tabs: [{ tab_id: 1, title: 'Example App', url: 'https://example.com/login', active: true }],
      },
    })

    // open
    const openRes = await h.sendRpc(ws, { id: 'rpc-open', op: 'open', url: 'https://example.org/docs' })
    assert.equal(openRes.id, 'rpc-open')
    assert.equal(openRes.result.tab_id, 101)
    assert.deepEqual(h.createdTabs[0], { url: 'https://example.org/docs', active: true })

    // navigate
    const navRes = await h.sendRpc(ws, { id: 'rpc-nav', op: 'navigate', tab_id: 101, url: 'https://example.org/guide' })
    assert.match(navRes.result.message, /Navigation started/)
    assert.deepEqual(h.updatedTabs.at(-1), { tabId: 101, props: { url: 'https://example.org/guide', active: true } })

    // inspect: collects visible controls (omits password & ignored), static text, PNG dimensions, screenshot
    const inspect1 = await h.sendRpc(ws, { id: 'rpc-inspect-1', op: 'inspect', tab_id: 1 })
    const obs = inspect1.result
    assert.ok(obs.snapshot_id)
    assert.equal(obs.title, 'Example App')
    assert.equal(obs.url, 'https://example.com/login')
    assert.equal(obs.width, 1280)
    assert.equal(obs.height, 720)
    assert.equal(obs.text, 'Welcome to Orqis')
    assert.deepEqual(obs._images, [makeFakePngBase64(1280, 720)])
    assert.deepEqual(obs.controls, [
      { element_id: '1', name: 'Email', role: 'textbox', password: false, submit: false, href: '', input_type: 'email' },
      { element_id: '2', name: 'Sign in', role: 'button', password: false, submit: true, href: '', input_type: '' },
      { element_id: '3', name: 'Docs', role: 'link', password: false, submit: false, href: 'https://example.com/docs', input_type: '' },
    ])

    // validate
    const valRes = await h.sendRpc(ws, { id: 'rpc-val', op: 'validate', tab_id: 1, snapshot_id: obs.snapshot_id, element_id: '1' })
    assert.deepEqual(valRes.result, {
      name: 'Email',
      role: 'textbox',
      password: false,
      submit: false,
      href: '',
      input_type: 'email',
    })

    // fill (on textbox element '1')
    h.debuggerCalls.length = 0
    const fillRes = await h.sendRpc(ws, {
      id: 'rpc-fill',
      op: 'fill',
      tab_id: 1,
      snapshot_id: obs.snapshot_id,
      element_id: '1',
      text: 'ada@example.com',
    })
    assert.match(fillRes.result.message, /Action completed/)
    assert.deepEqual(h.updatedWindows.at(-1), { windowId: 7, props: { focused: true } })
    assert.ok(h.debuggerCalls.some(c => c.method === 'DOM.focus' && c.params.backendNodeId === 11))
    assert.ok(h.debuggerCalls.some(c => c.method === 'Input.insertText' && c.params.text === 'ada@example.com'))

    // Re-inspect for click
    const obs2 = (await h.sendRpc(ws, { id: 'rpc-inspect-2', op: 'inspect', tab_id: 1 })).result
    h.debuggerCalls.length = 0
    const clickRes = await h.sendRpc(ws, {
      id: 'rpc-click',
      op: 'click',
      tab_id: 1,
      snapshot_id: obs2.snapshot_id,
      element_id: '2',
    })
    assert.match(clickRes.result.message, /Action completed/)
    const mouseClicks = h.debuggerCalls.filter(c => c.method === 'Input.dispatchMouseEvent')
    assert.deepEqual(
      mouseClicks.map(c => c.params),
      [
        { type: 'mousePressed', x: 140, y: 220, button: 'left', clickCount: 1 },
        { type: 'mouseReleased', x: 140, y: 220, button: 'left', clickCount: 1 },
      ],
    )

    // Non-editable fill rejected
    const obs3 = (await h.sendRpc(ws, { id: 'rpc-inspect-3', op: 'inspect', tab_id: 1 })).result
    const badFill = await h.sendRpc(ws, {
      id: 'rpc-bad-fill',
      op: 'fill',
      tab_id: 1,
      snapshot_id: obs3.snapshot_id,
      element_id: '2',
      text: 'nope',
    })
    assert.equal(badFill.error, 'Target is not editable')

    // click_coordinate scales 1280x720 screenshot coords -> 640x360 viewport coords
    h.debuggerCalls.length = 0
    const coordRes = await h.sendRpc(ws, {
      id: 'rpc-coord',
      op: 'click_coordinate',
      tab_id: 1,
      snapshot_id: obs3.snapshot_id,
      x: 640,
      y: 360,
    })
    assert.match(coordRes.result.message, /Action completed/)
    const coordClicks = h.debuggerCalls.filter(c => c.method === 'Input.dispatchMouseEvent')
    assert.deepEqual(
      coordClicks.map(c => c.params),
      [
        { type: 'mousePressed', x: 320, y: 180, button: 'left', clickCount: 1 },
        { type: 'mouseReleased', x: 320, y: 180, button: 'left', clickCount: 1 },
      ],
    )

    // Out-of-bounds click_coordinate rejected
    const obs4 = (await h.sendRpc(ws, { id: 'rpc-inspect-4', op: 'inspect', tab_id: 1 })).result
    const badCoord = await h.sendRpc(ws, {
      id: 'rpc-bad-coord',
      op: 'click_coordinate',
      tab_id: 1,
      snapshot_id: obs4.snapshot_id,
      x: 1280,
      y: 10,
    })
    assert.equal(badCoord.error, 'Coordinates are outside the screenshot')

    // scroll clamps amount to [-10, 10] and multiplies by -120
    h.debuggerCalls.length = 0
    const scrollRes = await h.sendRpc(ws, {
      id: 'rpc-scroll',
      op: 'scroll',
      tab_id: 1,
      snapshot_id: obs4.snapshot_id,
      amount: 25,
    })
    assert.match(scrollRes.result.message, /Action completed/)
    const wheelCall = h.debuggerCalls.find(c => c.method === 'Input.dispatchMouseEvent' && c.params.type === 'mouseWheel')
    assert.deepEqual(wheelCall.params, { type: 'mouseWheel', x: 320, y: 180, deltaX: 0, deltaY: -1200 })

    // hotkey dispatches keyDown + keyUp and rejects unsupported shortcuts
    const obs5 = (await h.sendRpc(ws, { id: 'rpc-inspect-5', op: 'inspect', tab_id: 1 })).result
    h.debuggerCalls.length = 0
    const hotkeyRes = await h.sendRpc(ws, {
      id: 'rpc-hotkey',
      op: 'hotkey',
      tab_id: 1,
      snapshot_id: obs5.snapshot_id,
      keys: 'shift+tab',
    })
    assert.match(hotkeyRes.result.message, /Action completed/)
    const keyCalls = h.debuggerCalls.filter(c => c.method === 'Input.dispatchKeyEvent')
    assert.deepEqual(
      keyCalls.map(c => c.params),
      [
        { type: 'keyDown', key: 'Tab', windowsVirtualKeyCode: 9, modifiers: 8 },
        { type: 'keyUp', key: 'Tab', windowsVirtualKeyCode: 9, modifiers: 8 },
      ],
    )

    const obs6 = (await h.sendRpc(ws, { id: 'rpc-inspect-6', op: 'inspect', tab_id: 1 })).result
    const badHotkey = await h.sendRpc(ws, {
      id: 'rpc-bad-hotkey',
      op: 'hotkey',
      tab_id: 1,
      snapshot_id: obs6.snapshot_id,
      keys: 'ALT+F4',
    })
    assert.equal(badHotkey.error, 'Unsupported browser shortcut')

    const unsupportedOp = await h.sendRpc(ws, {
      id: 'rpc-unknown-op',
      op: 'eval_js',
      tab_id: 1,
      snapshot_id: obs6.snapshot_id,
    })
    assert.equal(unsupportedOp.error, 'Unsupported operation')
  })

  test('security guard: password inputs are omitted on inspect and refused on validate/fill', async () => {
    const h = createExtensionHarness(makeInspectFixture(1))
    const ws = await h.pairConnected()
    const obs = (await h.sendRpc(ws, { id: 'insp', op: 'inspect', tab_id: 1 })).result

    // Password input (backendNodeId 12) must not be present in controls or reachable by ID.
    assert.equal(obs.controls.some(c => c.name === 'Password' || c.password), false)
    const missingPwdRef = await h.sendRpc(ws, {
      id: 'val-unknown',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs.snapshot_id,
      element_id: '4',
    })
    assert.equal(missingPwdRef.error, 'Unknown element; inspect again')

    // If a previously non-password textbox mutates into type="password", validate & fill refuse without typing.
    h.domNodesByTab.get(1)[11] = { nodeName: 'INPUT', attributes: ['type', 'password'] }
    h.debuggerCalls.length = 0

    const valMutated = await h.sendRpc(ws, {
      id: 'val-pwd',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs.snapshot_id,
      element_id: '1',
    })
    assert.equal(valMutated.error, 'Element changed; inspect again before acting')

    const fillMutated = await h.sendRpc(ws, {
      id: 'fill-pwd',
      op: 'fill',
      tab_id: 1,
      snapshot_id: obs.snapshot_id,
      element_id: '1',
      text: 'super-secret',
    })
    assert.equal(fillMutated.error, 'Element changed; inspect again before acting')
    assert.equal(h.debuggerCalls.some(c => c.method === 'Input.insertText'), false)
    assert.equal(h.debuggerCalls.some(c => c.method === 'DOM.focus'), false)
  })

  test('security guard: rejects incognito tabs and non-HTTP(S) URLs (chrome://, file://, about:, credentials)', async () => {
    const h = createExtensionHarness({
      tabs: [
        { id: 10, windowId: 1, title: 'Private', url: 'https://example.com', active: true, incognito: true },
        { id: 11, windowId: 1, title: 'Chrome', url: 'chrome://settings', active: false, incognito: false },
        { id: 12, windowId: 1, title: 'File', url: 'file:///etc/passwd', active: false, incognito: false },
        { id: 13, windowId: 1, title: 'About', url: 'about:blank', active: false, incognito: false },
        { id: 14, windowId: 1, title: 'Normal', url: 'https://example.com', active: false, incognito: false },
      ],
    })
    const ws = await h.pairConnected()

    const listed = await h.sendRpc(ws, { id: 'tabs-filter', op: 'tabs' })
    assert.deepEqual(listed.result.tabs.map(t => t.tab_id), [14])

    for (const badTabId of [10, 11, 12, 13]) {
      const res = await h.sendRpc(ws, { id: `insp-${badTabId}`, op: 'inspect', tab_id: badTabId })
      assert.equal(res.error, 'Only ordinary HTTP/HTTPS tabs can be controlled')
      assert.equal(h.attachedTabs.has(badTabId), false)
    }

    for (const badUrl of [
      'chrome://settings',
      'file:///tmp/secret.txt',
      'about:blank',
      'javascript:alert(1)',
      'https://alice:secret@example.com/',
    ]) {
      const openRes = await h.sendRpc(ws, { id: `open-${badUrl}`, op: 'open', url: badUrl })
      assert.equal(openRes.error, 'Use an HTTP/HTTPS URL without credentials')
      const navRes = await h.sendRpc(ws, { id: `nav-${badUrl}`, op: 'navigate', tab_id: 14, url: badUrl })
      assert.equal(navRes.error, 'Use an HTTP/HTTPS URL without credentials')
    }
    assert.equal(h.createdTabs.length, 0)
    assert.equal(h.updatedTabs.length, 0)
  })

  test('security guard: rejects stale snapshots (bad id, URL change, TTL > 300s, debugger events, detach, post-action reuse)', async () => {
    const h = createExtensionHarness(makeInspectFixture(1))
    const ws = await h.pairConnected()

    // Wrong snapshot_id
    const obs1 = (await h.sendRpc(ws, { id: 'i1', op: 'inspect', tab_id: 1 })).result
    const badId = await h.sendRpc(ws, {
      id: 'v-bad-id',
      op: 'validate',
      tab_id: 1,
      snapshot_id: 'not-the-snapshot',
      element_id: '1',
    })
    assert.equal(badId.error, 'Page observation is stale; inspect again')

    // Action invalidates snapshot immediately
    await h.sendRpc(ws, { id: 'scroll-1', op: 'scroll', tab_id: 1, snapshot_id: obs1.snapshot_id, amount: 1 })
    const reused = await h.sendRpc(ws, {
      id: 'v-reused',
      op: 'click',
      tab_id: 1,
      snapshot_id: obs1.snapshot_id,
      element_id: '2',
    })
    assert.equal(reused.error, 'Page observation is stale; inspect again')

    // Tab URL changed after inspect
    const obs2 = (await h.sendRpc(ws, { id: 'i2', op: 'inspect', tab_id: 1 })).result
    h.tabs.get(1).url = 'https://example.com/dashboard'
    const urlChanged = await h.sendRpc(ws, {
      id: 'v-url',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs2.snapshot_id,
      element_id: '1',
    })
    assert.equal(urlChanged.error, 'Page observation is stale; inspect again')
    h.tabs.get(1).url = 'https://example.com/login'

    // Snapshot TTL expired (> 300000 ms)
    const obs3 = (await h.sendRpc(ws, { id: 'i3', op: 'inspect', tab_id: 1 })).result
    h.advanceTime(300001)
    const expired = await h.sendRpc(ws, {
      id: 'v-ttl',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs3.snapshot_id,
      element_id: '1',
    })
    assert.equal(expired.error, 'Page observation is stale; inspect again')

    // Debugger navigation/DOM update event invalidates snapshot
    const obs4 = (await h.sendRpc(ws, { id: 'i4', op: 'inspect', tab_id: 1 })).result
    h.fireDebuggerEvent(1, 'Page.frameNavigated')
    const afterFrameNav = await h.sendRpc(ws, {
      id: 'v-frame-nav',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs4.snapshot_id,
      element_id: '1',
    })
    assert.equal(afterFrameNav.error, 'Page observation is stale; inspect again')

    const obs5 = (await h.sendRpc(ws, { id: 'i5', op: 'inspect', tab_id: 1 })).result
    h.fireDebuggerEvent(1, 'DOM.documentUpdated')
    const afterDomUpdate = await h.sendRpc(ws, {
      id: 'v-dom-upd',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs5.snapshot_id,
      element_id: '1',
    })
    assert.equal(afterDomUpdate.error, 'Page observation is stale; inspect again')

    // Debugger detach clears attachment and invalidates snapshot
    const obs6 = (await h.sendRpc(ws, { id: 'i6', op: 'inspect', tab_id: 1 })).result
    assert.ok(h.attachedTabs.has(1))
    h.fireDebuggerDetach(1)
    assert.equal(h.attachedTabs.has(1), false)
    const afterDetach = await h.sendRpc(ws, {
      id: 'v-detach',
      op: 'validate',
      tab_id: 1,
      snapshot_id: obs6.snapshot_id,
      element_id: '1',
    })
    assert.equal(afterDetach.error, 'Page observation is stale; inspect again')

    // Subsequent inspect re-attaches the debugger cleanly
    const obs7 = (await h.sendRpc(ws, { id: 'i7', op: 'inspect', tab_id: 1 })).result
    assert.ok(obs7.snapshot_id)
    assert.ok(h.attachedTabs.has(1))
  })
})
