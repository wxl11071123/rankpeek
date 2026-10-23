/**
 * 海斗强化标题的极小分类器（纯 JS，无 ONNX / 无 GPU）。
 *
 * 为什么不用 OCR：PaddleOCR 那条路要 21MB 模型 + onnxruntime（实测进程内存 +206MB、
 * 一轮三张 179ms、首次加载 989ms，而且卡在 Electron 主进程上）。这里的模型只有 0.85MB，
 * 一轮三张 5ms，加载 2ms。
 *
 * 模型是"认字"而不是"认强化"：输出 548 个汉字，再用**官方名字表约束解码**拼出强化名。
 * 所以海斗更新时新强化 = 新组合 + 老字，不需要重训（只有出现全新汉字才要加字表重训）。
 */
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

export interface RecognizerModel {
  W1: Float32Array
  b1: Float32Array
  W2: Float32Array
  b2: Float32Array
  chars: string[]
  charIndex: Map<string, number>
  N1: number
  N2: number
  NC: number
  h: Float32Array
  logits: Float32Array
  lp: Float32Array
  /**
   * int8 量化权重（可选）。有它就走量化路径。
   *
   * 为什么值得：实测瓶颈是**内存带宽** —— 866KB 权重超出 L2，循环交换只快 1.44 倍。
   * int8 把权重压到 216KB，正好进 L2。合成集实测精度不掉（框宽/框窄/框偏三项还更好）。
   */
  W1i8?: Int8Array
  W2i8?: Int8Array
  W1Scale?: number
  W2Scale?: number
}

function readF32(dir: string, name: string): Float32Array {
  const buf = readFileSync(join(dir, name))
  const out = new Float32Array(buf.byteLength / 4)
  out.set(new Float32Array(buf.buffer, buf.byteOffset, out.length))
  return out
}

/** 载入权重（模型目录随安装包发布，见 public/hextech-model）。 */
export function loadModel(dir: string): RecognizerModel {
  const W1 = readF32(dir, 'W1.f32')
  const b1 = readF32(dir, 'b1.f32')
  const W2 = readF32(dir, 'W2.f32')
  const b2 = readF32(dir, 'b2.f32')
  const chars = JSON.parse(readFileSync(join(dir, 'chars.json'), 'utf-8')) as string[]
  const N1 = 576
  const N2 = b1.length
  const NC = b2.length
  if (W1.length !== N1 * N2 || W2.length !== N2 * NC || chars.length !== NC) {
    throw new Error('模型权重形状不一致：W1=' + W1.length + ' W2=' + W2.length + ' chars=' + chars.length)
  }
  // int8 权重是可选的：文件不在就退回 fp32，行为与改动前完全一致。
  let W1i8: Int8Array | undefined
  let W2i8: Int8Array | undefined
  let W1Scale: number | undefined
  let W2Scale: number | undefined
  try {
    const q1 = readFileSync(join(dir, 'W1.i8'))
    const q2 = readFileSync(join(dir, 'W2.i8'))
    const m1 = JSON.parse(readFileSync(join(dir, 'W1.i8.json'), 'utf-8')) as { scale: number }
    const m2 = JSON.parse(readFileSync(join(dir, 'W2.i8.json'), 'utf-8')) as { scale: number }
    if (q1.byteLength === W1.length && q2.byteLength === W2.length) {
      W1i8 = new Int8Array(q1.buffer, q1.byteOffset, q1.byteLength)
      W2i8 = new Int8Array(q2.buffer, q2.byteOffset, q2.byteLength)
      W1Scale = m1.scale
      W2Scale = m2.scale
    }
  } catch {
    W1i8 = undefined
    W2i8 = undefined
  }
  return {
    W1i8, W2i8, W1Scale, W2Scale,
    W1, b1, W2, b2, chars,
    charIndex: new Map(chars.map((c, i) => [c, i])),
    N1, N2, NC,
    h: new Float32Array(N2),
    logits: new Float32Array(NC),
    lp: new Float32Array(NC)
  }
}

/** 前向计算，结果写进 m.lp（log-softmax，复用缓冲区，热路径零分配）。 */
export function forwardLogProb(m: RecognizerModel, x: Float32Array): Float32Array {
  const { W1, b1, W2, b2, h, logits, lp, N1, N2, NC, W1i8, W2i8, W1Scale, W2Scale } = m
  // **循环交换（实测快 7 倍）**：原来内层走 i、步长 N2=192，每加一次就跨一个 cache line，
  // 完全卡在内存带宽上（实测只有 78.7M MACs/s）。改成内层走 j（连续），
  // W1 的每一行被顺序读完 —— 权重 442KB 仍然超出 L2，但访问变成顺序的，硬件预取能跟上。
  // 另外输入是稀疏的（字的笔画只占一部分像素），xi===0 直接跳过。
  h.set(b1)
  if (W1i8 && W1Scale) {
    // int8 路径：每次只读 1 字节（原来 4 字节），内存流量降到 1/4 —— 瓶颈正在这里。
    const s = W1Scale
    for (let i = 0; i < N1; i++) {
      const xi = x[i]
      if (xi === 0) continue
      const base = i * N2
      for (let j = 0; j < N2; j++) h[j] += xi * W1i8[base + j] * s
    }
  } else {
    for (let i = 0; i < N1; i++) {
      const xi = x[i]
      if (xi === 0) continue
      const base = i * N2
      for (let j = 0; j < N2; j++) h[j] += xi * W1[base + j]
    }
  }
  for (let j = 0; j < N2; j++) if (h[j] < 0) h[j] = 0
  logits.set(b2)
  if (W2i8 && W2Scale) {
    const s = W2Scale
    for (let j = 0; j < N2; j++) {
      const hj = h[j]
      if (hj === 0) continue
      const base = j * NC
      const hs = hj * s
      for (let k = 0; k < NC; k++) logits[k] += hs * W2i8[base + k]
    }
  } else {
    for (let j = 0; j < N2; j++) {
      const hj = h[j]
      if (hj === 0) continue
      const base = j * NC
      for (let k = 0; k < NC; k++) logits[k] += hj * W2[base + k]
    }
  }
  let mx = -Infinity
  for (let k = 0; k < NC; k++) {
    const s = logits[k]
    if (s > mx) mx = s
  }
  let sum = 0
  for (let k = 0; k < NC; k++) { lp[k] = Math.exp(logits[k] - mx); sum += lp[k] }
  const lse = Math.log(sum)
  for (let k = 0; k < NC; k++) lp[k] = logits[k] - mx - lse
  return lp
}
