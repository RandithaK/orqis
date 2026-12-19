import { resolve } from 'path'
import { defineConfig } from 'electron-vite'
import react from '@vitejs/plugin-react'
import tailwindcss from 'tailwindcss'
import autoprefixer from 'autoprefixer'

export default defineConfig({
  main: {},
  preload: {},
  renderer: {
    build: { assetsInlineLimit: 0 }, // AudioWorklet must be a same-origin file under the app's CSP.
    resolve: {
      alias: {
        '@': resolve(__dirname, 'src/renderer/src'),
        '@brand': resolve(__dirname, '../../assets/brand')
      }
    },
    css: {
      postcss: {
        plugins: [tailwindcss({ config: resolve(__dirname, 'tailwind.config.js') }), autoprefixer()]
      }
    },
    plugins: [react()]
  }
})
