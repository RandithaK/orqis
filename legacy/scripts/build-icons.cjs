// Run through `npm --prefix apps/desktop run build:icons` after editing the master SVG.
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const { app, BrowserWindow, nativeImage } = require('electron')
const repo = path.resolve(__dirname, '..')
app.setPath('userData', fs.mkdtempSync(path.join(os.tmpdir(), 'orqis-icons-')))

function save(relative, data) {
  const destination = path.join(repo, relative)
  fs.mkdirSync(path.dirname(destination), { recursive: true })
  fs.writeFileSync(destination, data)
}

function ico(images) {
  const header = Buffer.alloc(6 + 16 * images.length)
  header.writeUInt16LE(1, 2)
  header.writeUInt16LE(images.length, 4)
  let offset = header.length
  images.forEach(({ size, png }, index) => {
    const entry = 6 + index * 16
    header.writeUInt8(size === 256 ? 0 : size, entry)
    header.writeUInt8(size === 256 ? 0 : size, entry + 1)
    header.writeUInt16LE(1, entry + 4)
    header.writeUInt16LE(32, entry + 6)
    header.writeUInt32LE(png.length, entry + 8)
    header.writeUInt32LE(offset, entry + 12)
    offset += png.length
  })
  return Buffer.concat([header, ...images.map(image => image.png)])
}

app.whenReady().then(async () => {
  try {
    const mark = fs.readFileSync(path.join(repo, 'assets/brand/orqis-mark.svg'), 'utf8')
    const geometry = mark.match(/<g id="loom">([\s\S]*?)<\/g>/)?.[1]
    if (!geometry) throw new Error('The master SVG must contain the Loom geometry group')
    const svg = (width, height, title, body) =>
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-labelledby="title"><title id="title">${title}</title>${body}</svg>\n`
    const at = (x, y, scale, color) => `<g transform="translate(${x} ${y}) scale(${scale})" color="${color}">${geometry}</g>`
    const text = (x, y, size, content, color = '#68766D') =>
      `<text x="${x}" y="${y}" font-family="Inter, system-ui, Segoe UI, Arial, sans-serif" font-size="${size}" fill="${color}">${content}</text>`
    const appSvg = svg(256, 256, 'Orqis app icon',
      `<rect x="8" y="8" width="240" height="240" rx="60" fill="#1E7D4F"/>${at(24, 24, 3.25, '#FFFFFF')}`)
    save('assets/brand/orqis-app.svg', appSvg)
    save('assets/brand/orqis-mark-white.svg', mark.replace('color="#1E7D4F"', 'color="#FFFFFF"'))
    const wordmark = color => svg(256, 64, 'Orqis', `${at(0, 0, 1, color)}<text x="77" y="47" font-family="Inter, system-ui, Segoe UI, Arial, sans-serif" font-size="44" font-weight="600" letter-spacing="-1.5" fill="${color}">Orqis</text>`)
    save('assets/brand/orqis-wordmark.svg', wordmark('#1E7D4F'))
    save('assets/brand/orqis-wordmark-dark.svg', wordmark('#76D6A0'))

    const win = new BrowserWindow({ width: 512, height: 512, show: false, frame: false, transparent: true,
      backgroundColor: '#00000000', webPreferences: { sandbox: true, contextIsolation: true, backgroundThrottling: false, offscreen: true } })
    async function render(source, width, height) {
      console.log(`Rendering ${width}x${height}`)
      const content = source.replace('<svg ', '<svg style="width:100vw;height:100vh;display:block" ')
      await win.loadURL('data:text/html;charset=utf-8,' + encodeURIComponent(
        `<html><body style="margin:0;overflow:hidden;background:transparent">${content}</body></html>`))
      if (!win.webContents.debugger.isAttached()) win.webContents.debugger.attach('1.3')
      await win.webContents.debugger.sendCommand('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false })
      await win.webContents.debugger.sendCommand('Emulation.setDefaultBackgroundColorOverride', { color: { r: 0, g: 0, b: 0, a: 0 } })
      await win.webContents.executeJavaScript('document.fonts.ready.then(() => true)')
      const capture = await win.webContents.debugger.sendCommand('Page.captureScreenshot', {
        format: 'png', captureBeyondViewport: true, clip: { x: 0, y: 0, width, height, scale: 1 }
      })
      const image = nativeImage.createFromBuffer(Buffer.from(capture.data, 'base64'))
      const size = image.getSize()
      if (size.width !== width || size.height !== height) throw new Error('Unexpected export dimensions')
      return image
    }

    const image = await render(appSvg, 512, 512)
    const resized = size => image.resize({ width: size, height: size, quality: 'best' }).toPNG()
    save('assets/brand/orqis-icon.png', image.toPNG())
    save('apps/desktop/build/resources/icon.png', resized(256))
    save('apps/desktop/build/resources/icon.ico', ico([16, 24, 32, 48, 64, 128, 256].map(size => ({ size, png: resized(size) }))))
    for (const size of [16, 32, 48, 128]) save(`apps/browser-extension/icons/icon-${size}.png`, resized(size))

    const preview = svg(1120, 640, 'Orqis Loom identity', `
      <rect width="1120" height="640" rx="28" fill="#F6F7F6"/>
      ${text(64, 65, 13, 'ORQIS / LOOM')}
      ${at(64, 127, 1.9, '#1E7D4F')}
      <text x="216" y="224" font-family="Inter, system-ui, Segoe UI, sans-serif" font-size="84" font-weight="600" letter-spacing="-4" fill="#15261D">Orqis</text>
      ${text(68, 304, 21, 'Separate paths. Shared work.', '#66746B')}
      <path d="M64 358H1056" stroke="#D9E0DA"/>
      <rect x="64" y="403" width="128" height="128" rx="32" fill="#1E7D4F"/>${at(78, 417, 1.56, '#FFFFFF')}
      <rect x="256" y="403" width="128" height="128" rx="32" fill="#15261D"/>${at(270, 417, 1.56, '#76D6A0')}
      ${at(462, 438, .75, '#1E7D4F')}${at(562, 446, .5, '#1E7D4F')}${at(646, 450, .375, '#1E7D4F')}${at(718, 454, .25, '#1E7D4F')}
      ${text(98, 569, 14, 'App icon')}${text(280, 569, 14, 'Dark theme')}
      ${text(478, 523, 13, '48')}${text(570, 523, 13, '32')}${text(650, 523, 13, '24')}${text(718, 523, 13, '16')}
      <circle cx="977" cy="461" r="25" fill="#1E7D4F"/><circle cx="1041" cy="461" r="25" fill="#15261D"/>
    `)
    save('assets/brand/preview.svg', preview)
    save('assets/brand/preview.png', (await render(preview, 1120, 640)).toPNG())
    console.log('Exported Loom SVGs, PNGs, extension icons and a seven-size Windows ICO')
    app.exit(0)
  } catch (error) { console.error(error); app.exit(1) }
})
setTimeout(() => { console.error('Icon export timed out'); app.exit(1) }, 30000)
