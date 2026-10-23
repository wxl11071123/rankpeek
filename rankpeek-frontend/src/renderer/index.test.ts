import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const source = readFileSync(new URL('./index.html', import.meta.url), 'utf8')

test('content security policy allows local backend and RankPeek cloud API requests', () => {
  // **必须是通配端口**：后端端口是运行时挑的（8080~8120，见 api/backendUrl.ts）。
  // 写死 8080 的话，一旦 8080 被占、后端换到 8081，所有请求会被 CSP 静默拦掉 ——
  // 表现是"整个界面什么都不工作"，而报错只在控制台，很难查。
  assert.match(source, /connect-src[^"]*http:\/\/127\.0\.0\.1:\*/)
  assert.match(source, /connect-src[^"]*ws:\/\/127\.0\.0\.1:\*/)
  assert.match(source, /connect-src[^"]*http:\/\/127\.0\.0\.1:18080/)
  assert.match(source, /connect-src[^"]*https:\/\/api\.rankpeek\.cn/)
  // 图片资源同样走通配端口（图标是从后端代理的）
  assert.match(source, /img-src[^"]*http:\/\/127\.0\.0\.1:\*/)
})
