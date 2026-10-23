import { defineConfig } from 'vite'
import { resolve } from 'path'

export default defineConfig({
  // 同 vite.config.main.mts：preload 也不需要 public/ 的副本
  publicDir: false,
  build: {
    outDir: resolve(__dirname, 'dist/preload'),
    emptyOutDir: true,
    lib: {
      entry: resolve(__dirname, 'src/preload/preload.ts'),
      formats: ['cjs'],
      fileName: () => 'preload.js'
    },
    rollupOptions: {
      external: ['electron'],
      output: {
        entryFileNames: 'preload.js'
      }
    },
    minify: false
  }
})
