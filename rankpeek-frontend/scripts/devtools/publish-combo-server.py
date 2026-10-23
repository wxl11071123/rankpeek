#!/usr/bin/env python3
"""把上传上来的 combo.bin 发布进当前 dataVersion 目录，并在 version.json 里登记。

【为什么需要它】
combo.bin（局内组合/装备推荐的快照）由**本地采集库**离线算出来（324 万局），
而 version.json 的 dataVersion 由 aggregate_hextech.py 每 30 分钟重算 —— 两者节奏不同。
所以这里跟着聚合跑一遍：把母本复制进当前版本目录、更新 sha256。

【为什么不改 nginx】
客户端从 /hextech/{dataVersion}/combo.bin 下载，那条 immutable 规则已经覆盖，
不需要新增任何 location。

【母本不对外服务】
母本在 /srv/rankpeek/data/hextech/combo.bin，nginx 没有对应规则（location / 会 404），
客户端只能从带版本的目录里拿。
"""
import hashlib
import json
import os
import sys
import time

DATA = '/srv/rankpeek/data/hextech'
MASTER = os.path.join(DATA, 'combo.bin')
SIDECAR = os.path.join(DATA, 'combo.bin.json')
VERSION = os.path.join(DATA, 'version.json')


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def main():
    if not os.path.exists(MASTER):
        print('没有母本 combo.bin，跳过')
        return 0
    try:
        with open(VERSION, 'r', encoding='utf-8') as f:
            version = json.load(f)
    except Exception as e:
        print('version.json 读不了:', e)
        return 1
    data_version = version.get('dataVersion')
    if not data_version:
        print('version.json 没有 dataVersion，跳过')
        return 1
    target_dir = os.path.join(DATA, data_version)
    if not os.path.isdir(target_dir):
        print('目标目录不存在:', target_dir)
        return 1

    digest = sha256_file(MASTER)
    size = os.path.getsize(MASTER)
    target = os.path.join(target_dir, 'combo.bin')
    changed = True
    if os.path.exists(target) and sha256_file(target) == digest:
        changed = False
    else:
        tmp = target + '.tmp'
        with open(MASTER, 'rb') as src, open(tmp, 'wb') as dst:
            for chunk in iter(lambda: src.read(1 << 20), b''):
                dst.write(chunk)
        os.replace(tmp, target)

    # 母本旁边那份 sidecar 里有 games / versions / generatedAt，取 patch 给客户端显示
    patch = None
    games = None
    generated_at = int(time.time() * 1000)
    try:
        with open(SIDECAR, 'r', encoding='utf-8') as f:
            meta = json.load(f)
        games = meta.get('games')
        generated_at = int(meta.get('generatedAt') or generated_at)
        versions = meta.get('versions') or {}
        if versions:
            def seg(v):
                return [int(x) if x.isdigit() else 0 for x in v.split('.')]
            best = max(versions.keys(), key=seg)
            patch = '.'.join(best.split('.')[:2])
    except Exception as e:
        print('sidecar 读不了（不影响发布）:', e)

    files = version.setdefault('files', {})
    entry = dict(files.get('combo.bin') or {})
    entry.update({'sha256': digest, 'size': size, 'generatedAt': generated_at})
    if patch:
        entry['patch'] = patch
    if games:
        entry['games'] = games
    if files.get('combo.bin') != entry:
        files['combo.bin'] = entry
        tmp = VERSION + '.tmp'
        with open(tmp, 'w', encoding='utf-8') as f:
            json.dump(version, f, ensure_ascii=False, separators=(',', ':'))
        os.replace(tmp, VERSION)
        print('version.json 已更新 combo.bin: sha=%s size=%s patch=%s games=%s' % (digest[:12], size, patch, games))
    else:
        print('combo.bin 无变化（sha=%s）' % digest[:12])
    print('文件复制:', '已更新' if changed else '内容相同，未重写')
    return 0


if __name__ == '__main__':
    sys.exit(main())
