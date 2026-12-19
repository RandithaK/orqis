// Launch the built app with isolated local state, no engine, and hidden windows.
const path = require('node:path')

if (!process.versions.electron) {
  const { spawnSync } = require('node:child_process')
  const electron = require('../apps/desktop/node_modules/electron')
  const env = { ...process.env }
  delete env.ELECTRON_RUN_AS_NODE
  const result = spawnSync(electron, [__filename], { env, stdio: 'inherit', windowsHide: true })
  if (result.error) console.error(result.error)
  process.exit(result.status ?? 1)
}

const assert = require('node:assert/strict')
const { mkdtempSync } = require('node:fs')
const { tmpdir } = require('node:os')
const { app, globalShortcut } = require('electron')

app.setName('Orqis desktop smoke test')
app.setPath('userData', mkdtempSync(path.join(tmpdir(), 'orqis-smoke-')))
process.env.ORQIS_NO_BACKEND = '1'
process.env.ORQIS_BACKEND_PORT = '18765'
delete process.env.ELECTRON_RENDERER_URL
globalShortcut.register = () => false

const timeout = setTimeout(() => {
  console.error('Desktop smoke test timed out')
  app.exit(1)
}, 20000)

app.once('browser-window-created', (_event, win) => {
  win.show = () => {}
  win.showInactive = () => {}
  win.webContents.on('render-process-gone', (_e, details) => {
    console.error('Renderer exited:', details.reason)
    app.exit(1)
  })
  win.webContents.once('did-finish-load', async () => {
    try {
      let navigation = []
      for (let attempt = 0; attempt < 40; attempt++) {
        navigation = await win.webContents.executeJavaScript(
          "Array.from(document.querySelectorAll('nav button'), button => button.textContent)"
        )
        if (navigation.length) break
        await new Promise(resolve => setTimeout(resolve, 100))
      }
      assert.ok(navigation.includes('Assistant'), 'Product navigation renders')
      assert.ok(!navigation.some(label => /research|benchmark/i.test(label)), 'Research navigation is excluded')
      const bridge = await win.webContents.executeJavaScript('window.orqis.backendUrl')
      assert.equal(bridge, 'http://127.0.0.1:18765', 'Preload exposes the isolated engine URL')
      await win.webContents.executeJavaScript(`Array.from(document.querySelectorAll('nav button'))
        .find(button => button.textContent === 'Home').click()`)
      let clicked = false
      for (let attempt = 0; attempt < 40; attempt++) {
        clicked = await win.webContents.executeJavaScript(`(() => {
          const button = Array.from(document.querySelectorAll('button')).find(
            item => item.textContent.includes('Talk to your assistant'))
          button?.click()
          return !!button
        })()`)
        if (clicked) break
        await new Promise(resolve => setTimeout(resolve, 100))
      }
      assert.ok(clicked, 'Assistant quick action is present')
      let content = ''
      for (let attempt = 0; attempt < 40; attempt++) {
        content = await win.webContents.executeJavaScript("document.querySelector('main').innerText")
        if (content.includes('Personal assistant')) break
        await new Promise(resolve => setTimeout(resolve, 100))
      }
      assert.ok(content.includes('Personal assistant'), 'Assistant quick action opens its page')
      console.log(`Desktop smoke passed on Electron ${process.versions.electron}`)
      clearTimeout(timeout)
      app.exit(0)
    } catch (error) {
      console.error(error)
      app.exit(1)
    }
  })
})

require(path.resolve(__dirname, '../apps/desktop/out/main/index.js'))
