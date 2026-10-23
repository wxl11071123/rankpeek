import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { rmSync } from 'fs'
import { resolve } from 'path'

export default defineConfig({
  plugins: [
    vue(),
    {
      name: 'exclude-public-assets-from-renderer-bundle',
      // 渲染层不需要这几份：game-assets 走本地后端 / 清单；模型和快照是**主进程**从
      // resources/public 读的（见 modelDirs / snapshotDirs 的查找顺序）。
      // 留在这里等于每个 bundle 白带一份，打进 asar 白占体积。
      closeBundle() {
        for (const name of ['game-assets', 'hextech-model', 'hextech-combo', 'hextech-templates']) {
          rmSync(resolve(__dirname, 'dist/renderer', name), { recursive: true, force: true })
        }
      }
    }
  ],
  base: './',
  root: 'src/renderer',
  publicDir: resolve(__dirname, 'public'),
  define: {
    global: 'globalThis'
  },
  resolve: {
    alias: {
      '@': resolve(__dirname, 'src/renderer')
    }
  },
  build: {
    outDir: resolve(__dirname, 'dist/renderer'),
    emptyOutDir: true,
    rollupOptions: {
      output: {
        manualChunks: {
          'vue-vendor': ['vue', 'vue-router', 'pinia'],
          'stomp': ['@stomp/stompjs', 'sockjs-client']
        }
      }
    }
  },
  server: {
    port: 5173,
    strictPort: true
  }
})
