# -*- coding: utf-8 -*-
"""从 haidou.db 生成发版用的组合推荐快照。

产物是一个自描述二进制（gzip）：JS 侧只需 zlib.gunzipSync + DataView 就能读，
不需要任何第三方库。表结构按"收缩估计阶梯"组织 ——

    L0 全局强化胜率  ->  L1 强化对  ->  L2 英雄×强化  ->  L3 英雄×强化1×强化2

为什么必须分层：L3 只有 4% 的格子有 >=10 样本，直接查表大部分牌都查不到值；
面板对每一张牌都按样本量在这些层之间加权回退，才能"每张牌都给得出数"。
"""
import sqlite3, json, time, gzip, os
import numpy as np

import argparse
_ap = argparse.ArgumentParser(description='从 haidou.db 生成组合推荐快照 combo.bin')
_ap.add_argument('--db', default=r'D:\rankpeek-collector\data\haidou.db')
_ap.add_argument('--out', default=r'D:\rankpeek rebuild\rankpeek-frontend\public\hextech-combo\combo.bin')
_ap.add_argument('--only-version', default='', help='只统计该版本前缀，如 16.21；留空=全库')
_args = _ap.parse_args()
DB = _args.db
OUT = _args.out
ONLY_VERSION = _args.only_version
L3_MIN = 10

DT = np.dtype([('champ','<u2'),('flag','u1'),('a1','<u2'),('a2','<u2'),('a3','<u2'),('a4','<u2'),
               ('i0','<u2'),('i1','<u2'),('i2','<u2'),('i3','<u2'),('i4','<u2'),('i5','<u2'),('i6','<u2')])
ROW = 25

# **只统计前 6 格（背包）**，第 7 格 i6 是饰品格。
#
# 为什么必须排除：实测 19 万行里 i6 的取值只有 2052（魄罗佳肴，80%）、23405（10.6%）、0（9.3%）、
# 3330（0.3%）—— 全是饰品，没有一件是玩家能"按需买"的出装。
# 之前把 i6 也算进出装统计，结果 23405 直接顶到了推荐第一位
# （英雄 22 下 63.4%、n=27230），而它在任何公开目录（DDragon / LCU，各 870 件）里都查不到名字，
# 胜率 65.5% 也只是"拿到饰品的人本来就在赢"的选择偏差 —— 推给玩家既买不到也没意义。
ITEM_SLOTS = ('i0','i1','i2','i3','i4','i5')


def batches(cur, n=40000):
    # **只统计指定版本**：组合推荐必须和游戏版本对应，混版本会把旧版本的
    # 装备/强化搭配算进新版本（16.19 和 16.20 的强化池完全不同）。
    if ONLY_VERSION:
        cur.execute("SELECT players FROM games WHERE version LIKE ?", (ONLY_VERSION + '%',))
    else:
        cur.execute('SELECT players FROM games')
    while True:
        rows = cur.fetchmany(n)
        if not rows:
            return
        buf = bytearray()
        for (b,) in rows:
            if b and len(b) % ROW == 0:
                buf += b
        if buf:
            yield np.frombuffer(bytes(buf), dtype=DT)


def main():
    t0 = time.time()
    con = sqlite3.connect('file:%s?mode=ro' % DB.replace('\\', '/'), uri=True)
    cur = con.cursor()
    if ONLY_VERSION:
        ver = dict(cur.execute('SELECT version, COUNT(*) FROM games WHERE version LIKE ? GROUP BY 1',
                               (ONLY_VERSION + '%',)).fetchall())
    else:
        ver = dict(cur.execute('SELECT version, COUNT(*) FROM games GROUP BY 1').fetchall())
    print('库内版本:', ver, flush=True)

    # ---- 第一遍：只要用到的 id 集合 ----
    A, C, I = set(), set(), set()
    n = 0
    for a in batches(cur):
        n += len(a)
        A.update(np.unique(a['a1']).tolist()); A.update(np.unique(a['a2']).tolist())
        C.update(np.unique(a['champ']).tolist())
        for k in ITEM_SLOTS:
            I.update(np.unique(a[k]).tolist())
        if n % 4000000 < 40000:
            print('  扫描 %d 行 %.0fs' % (n, time.time()-t0), flush=True)
    AUG = np.array(sorted(x for x in A if x > 0), np.int64)
    CH = np.array(sorted(x for x in C if x > 0), np.int64)
    ITEM = np.array(sorted(x for x in I if x > 0), np.int64)
    NA, NC, NI = len(AUG), len(CH), len(ITEM)
    print('英雄 %d | 强化 %d | 装备 %d   (%.0fs)' % (NC, NA, NI, time.time()-t0), flush=True)

    # 装备白名单：只留"成品装"。（白名单由 scripts/devtools/build-hextech-item-filter.py
    # 从 DDragon 生成；**游戏更新后要重跑那个脚本**，否则新装备会因为不在名单里被丢掉。）
    # DDragon 里组件有 into、起始装总价很低（守护者系列 950、标签带 Lane）。
    # 实测按胜率排出来的头部/尾部几乎全是这两类（守护者战锤 950 / 死刑宣告 800 /
    # 碎裂的护臂 1600 / 禁忌雕像 600），它们的高/低胜率反映的是"谁在什么局势下买了它"，
    # 不是装备强度 —— 所以不要出现在推荐里。
    filter_file = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'hextech-item-filter.json')
    if os.path.exists(filter_file):
        keep_items = set(int(x) for x in json.load(open(filter_file, encoding='utf-8'))['keep'])
        before = len(ITEM)
        ITEM = np.array([int(x) for x in ITEM if int(x) in keep_items], np.int64)
        NI = len(ITEM)
        print('装备白名单: %d -> %d（只留成品装）' % (before, NI), flush=True)
    else:
        print('WARN 没有 hextech-item-filter.json，装备不做过滤', flush=True)

    la = np.full(65536, -1, np.int32); la[AUG] = np.arange(NA)
    lc = np.full(65536, -1, np.int32); lc[CH] = np.arange(NC)
    li = np.full(65536, -1, np.int32); li[ITEM] = np.arange(NI)

    cAug = np.zeros(NA, np.int64); wAug = np.zeros(NA, np.int64)
    cPair = np.zeros(NA*NA, np.int64); wPair = np.zeros(NA*NA, np.int64)
    cChA = np.zeros(NC*NA, np.int64); wChA = np.zeros(NC*NA, np.int64)
    cL3 = np.zeros(NC*NA*NA, np.int32); wL3 = np.zeros(NC*NA*NA, np.int32)
    cChI = np.zeros(NC*NI, np.int64); wChI = np.zeros(NC*NI, np.int64)
    cAugI = np.zeros(NA*NI, np.int64); wAugI = np.zeros(NA*NI, np.int64)
    cCh = np.zeros(NC, np.int64); wCh = np.zeros(NC, np.int64)
    cIt = np.zeros(NI, np.int64); wIt = np.zeros(NI, np.int64)

    rows_used = 0
    for a in batches(cur):
        ch = lc[a['champ']]; win = (a['flag'] & 1).astype(np.int64)
        a1 = la[a['a1']]; a2 = la[a['a2']]
        # 【2026-10-18 修 bug】以前这里只取 a1/a2，**a3、a4（11 级、15 级两选）整个没统计**。
        # 后果：主要出现在后期的强化，样本只剩前期那一点点，胜率完全失真。
        # 实测（用户报的「面包系」）：面包和黄油真实 47.80%（阶段2 只有 1.8% 的样本），
        # 快照却显示 56.00% —— 正是「阶段2 那 18433 条」的值，于是它在每个英雄上都虚高排第一。
        # 用 a1+a2 的样本数也能验证：167436+125016=292452、189572+131643=321215，
        # 与旧快照的 augN 一位不差 —— 铁证。
        # 单强化口径（L0/L2/强化×装备）必须用满 4 个阶段；组合对 L1/L3 仍按「前两选」的语义。
        a3 = la[a['a3']]; a4 = la[a['a4']]
        okc = ch >= 0
        # L0 全局：四个阶段全算
        for ai in (a1, a2, a3, a4):
            m = ai >= 0
            cAug += np.bincount(ai[m], minlength=NA)
            wAug += np.bincount(ai[m], weights=win[m].astype(float), minlength=NA).astype(np.int64)
        # L1 强化对
        m = (a1 >= 0) & (a2 >= 0)
        if m.any():
            f = a1[m]*NA + a2[m]
            cPair += np.bincount(f, minlength=NA*NA)
            wPair += np.bincount(f, weights=win[m].astype(float), minlength=NA*NA).astype(np.int64)
        # L2 英雄×强化（四个阶段合并）+ L3（组合对仍按前两选）
        for ai in (a1, a2, a3, a4):
            m = okc & (ai >= 0)
            if m.any():
                f = ch[m]*NA + ai[m]
                cChA += np.bincount(f, minlength=NC*NA)
                wChA += np.bincount(f, weights=win[m].astype(float), minlength=NC*NA).astype(np.int64)
        m = okc & (a1 >= 0) & (a2 >= 0)
        if m.any():
            f = (ch[m]*NA + a1[m])*NA + a2[m]
            cL3 += np.bincount(f, minlength=NC*NA*NA).astype(np.int32)
            wL3 += np.bincount(f, weights=win[m].astype(float), minlength=NC*NA*NA).astype(np.int32)
            rows_used += int(m.sum())
        # 装备：每个英雄的 6 个背包格 + 强化×装备（出装差异）。饰品格 i6 不计，见 ITEM_SLOTS 说明。
        for k in ITEM_SLOTS:
            it = li[a[k]]
            m = okc & (it >= 0)
            if m.any():
                f = ch[m]*NI + it[m]
                cChI += np.bincount(f, minlength=NC*NI)
                wChI += np.bincount(f, weights=win[m].astype(float), minlength=NC*NI).astype(np.int64)
            for ai in (a1, a2, a3, a4):
                m = (ai >= 0) & (it >= 0)
                if m.any():
                    f = ai[m]*NI + it[m]
                    cAugI += np.bincount(f, minlength=NA*NI)
                    wAugI += np.bincount(f, weights=win[m].astype(float), minlength=NA*NI).astype(np.int64)
        m = okc
        cCh += np.bincount(ch[m], minlength=NC)
        wCh += np.bincount(ch[m], weights=win[m].astype(float), minlength=NC).astype(np.int64)
        for k in ITEM_SLOTS:
            it = li[a[k]]; m = it >= 0
            if m.any():
                cIt += np.bincount(it[m], minlength=NI)
                wIt += np.bincount(it[m], weights=win[m].astype(float), minlength=NI).astype(np.int64)
    con.close()
    print('参与统计的 (英雄,强化1,强化2) 记录 %d 条   累计 %.0fs' % (rows_used, time.time()-t0), flush=True)

    # ---- 打包 ----
    def wr(c, w):
        return np.round(10000.0*w/np.maximum(c, 1)).astype('<u2')
    def cn(c):
        # 计数用 u32。以前夹在 65535，热门英雄的热门装备会被全部截断成同一个值 ——
        # 女枪前 6 件装备的"出装份额"因此都是 6.72%，任何基于份额的门槛都建在截断值上。
        # 胜率仍走 u16（×10000 最大 10000，不会溢出）。
        return np.ascontiguousarray(c, dtype='<u4')

    idx3 = np.flatnonzero(cL3 >= L3_MIN)
    ch3 = (idx3 // (NA*NA)).astype('<u2')
    a13 = ((idx3 // NA) % NA).astype('<u2')
    a23 = (idx3 % NA).astype('<u2')
    # 按组合键排序落盘：客户端可以用 uint32 键做二分查找，不用在启动时建 33 万条 Map
    order = np.argsort((ch3.astype(np.int64)*NA + a13)*NA + a23)
    ch3, a13, a23 = ch3[order], a13[order], a23[order]
    wr3 = wr(cL3[idx3], wL3[idx3])[order]
    n3 = cn(cL3[idx3])[order]

    sections = []
    blob = bytearray()
    def add(name, arr, dtype, shape):
        raw = np.ascontiguousarray(arr, dtype=dtype).tobytes()
        # 每段起始偏移对齐到 4 字节：客户端对 u32 段直接用 Uint32Array 视图化，
        # 偏移不是 4 的倍数会抛 RangeError（和头部对齐是同一个坑）。
        while len(blob) % 4:
            blob.append(0)
        sections.append({'name': name, 'dtype': dtype, 'shape': list(shape), 'offset': len(blob), 'bytes': len(raw)})
        blob.extend(raw)

    add('augWr', wr(cAug, wAug), '<u2', (NA,));    add('augN', cn(cAug), '<u4', (NA,))
    add('pairWr', wr(cPair, wPair), '<u2', (NA, NA)); add('pairN', cn(cPair), '<u4', (NA, NA))
    add('champAugWr', wr(cChA, wChA), '<u2', (NC, NA)); add('champAugN', cn(cChA), '<u4', (NC, NA))
    add('champWr', wr(cCh, wCh), '<u2', (NC,));    add('champN', cn(cCh), '<u4', (NC,))
    add('itemWr', wr(cIt, wIt), '<u2', (NI,));     add('itemN', cn(cIt), '<u4', (NI,))
    add('champItemWr', wr(cChI, wChI), '<u2', (NC, NI)); add('champItemN', cn(cChI), '<u4', (NC, NI))
    add('augItemWr', wr(cAugI, wAugI), '<u2', (NA, NI)); add('augItemN', cn(cAugI), '<u4', (NA, NI))
    add('l3Champ', ch3, '<u2', (len(idx3),)); add('l3A1', a13, '<u2', (len(idx3),))
    add('l3A2', a23, '<u2', (len(idx3),))
    add('l3Wr', wr3, '<u2', (len(idx3),)); add('l3N', n3, '<u4', (len(idx3),))

    header = {
        # v2：计数段从 u16 改成 u32（见 cn()）。客户端按 version 分支解析。
        'format': 'rankpeek-hextech-combo', 'version': 2, 'generatedAt': int(time.time()*1000),
        'games': sum(ver.values()), 'versions': ver, 'rowsUsed': rows_used, 'l3Min': L3_MIN,
        'champs': CH.tolist(), 'augs': AUG.tolist(), 'items': ITEM.tolist(), 'sections': sections
    }
    hj = json.dumps(header, ensure_ascii=False, separators=(',', ':')).encode('utf-8')
    # **头部必须补齐到 4 的倍数**：紧跟在后面的是裸数组，JS 侧直接
    # new Uint16Array/Uint32Array(buffer, body + offset, n)，起始偏移不满足各自对齐
    # 就抛 RangeError（u16 要偶数、u32 要 4 的倍数）。补齐到 4 两种都满足。
    # 头部长短取决于时间戳/数字位数，所以这个 bug 是"偶尔出现、换个时间跑就好"
    # 的那种 —— 第一次跑碰巧对齐，第二次就炸了。补空格而不是补 \0，方便万一要看。
    while len(hj) % 4:
        hj += b' '
    out = bytearray(b'RPHT0001') + len(hj).to_bytes(4, 'little') + hj + bytes(blob)
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    packed = gzip.compress(bytes(out), 6)
    with open(OUT, 'wb') as f:
        f.write(packed)
    print('快照: %s  原始 %.2fMB  gzip %.2fMB  L3 %d 格' % (
        OUT, len(out)/1048576, len(packed)/1048576, len(idx3)), flush=True)
    with open(OUT + '.json', 'w', encoding='utf-8') as f:
        json.dump(header, f, ensure_ascii=False)

    # ---- 自检：不是"跑通了但没数据" ----
    print('\n--- 自检 ---')
    print('英雄场次 top5:', [(int(CH[i]), int(cCh[i])) for i in np.argsort(-cCh)[:5]])
    print('强化样本 top5:', [(int(AUG[i]), int(cAug[i])) for i in np.argsort(-cAug)[:5]])
    print('装备样本 top5:', [(int(ITEM[i]), int(cIt[i])) for i in np.argsort(-cIt)[:5]])
    print('英雄×装备 格子 >=100 样本: %d / %d' % (int((cChI >= 100).sum()), cChI.size))
    # 收缩估计的 L3 权重：kappa 取 40
    L1 = cPair.reshape(NA, NA)
    for T in (10, 30):
        print('L3 >=%d 样本: %d 格 (%.2f%%)' % (T, int((cL3 >= T).sum()), 100.0*(cL3 >= T).mean()))
    base = (10000.0*wAug/np.maximum(cAug, 1))
    k = 40.0
    p1 = (wPair.reshape(NA, NA) + k*(base[:, None]/10000.0*cPair.reshape(NA, NA))/2) / (cPair.reshape(NA, NA) + k)
    print('\nL1 强化对样本 >=100 的比例 %.1f%%' % (100.0*(cPair >= 100).mean()))
    top = np.argsort(-cPair)[:5]
    print('最强强化对（按样本）:', [((int(AUG[i//NA]), int(AUG[i%NA])), int(cPair[i])) for i in top])
    print('总耗时 %.0fs' % (time.time()-t0), flush=True)


main()
