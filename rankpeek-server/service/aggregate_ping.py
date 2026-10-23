#!/usr/bin/env python3
"""匿名日活聚合。

nginx 的 ping.log 每行是「日期 哈希 版本」——没有 IP、没有 UA、没有请求行。
这个脚本每小时把新出现的哈希并进当天的集合，算出"那天有多少台不同的机器"，
然后把原始日志整份删掉：服务端长期只留「某天有多少人 + 版本分布」这个数字。

只保留最近 2 天的哈希集合（今天的可能还没算完，昨天的兜跨天），
更早的只剩计数，谁也拿不回去对是哪台机器。
"""
import json
import os
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone

LOG = '/srv/rankpeek/logs/ping.log'
ROT = '/srv/rankpeek/logs/ping.log.rot'
SETS = '/srv/rankpeek/data/stats/ping'
OUT = '/srv/rankpeek/data/stats/daily_active.json'
KEEP_DAYS = 2

DAY_RE = re.compile(r'^\d{4}-\d{2}-\d{2}$')
KEY_RE = re.compile(r'^[0-9a-f]{64}$')
VER_RE = re.compile(r'^[0-9A-Za-z._-]{1,24}$')


def log(message):
    stamp = datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    print('[%s] %s' % (stamp, message), flush=True)


def rotate():
    """把 nginx 的日志挪走、让它重开一个新文件，再把挪走的那份读回来。

    顺序很关键：先 mv，再让 nginx reopen，最后才读 .rot。
    mv 到 reopen 之间写进来的行还落在旧 fd 上，也就是 .rot 里 —— 放在 reopen
    之后读就不会漏。反过来先读再 mv 就会丢掉这个窗口里的请求。
    """
    if not os.path.exists(LOG) or os.path.getsize(LOG) == 0:
        return []
    try:
        os.replace(LOG, ROT)
    except OSError as exc:
        log('rotate failed: %s' % exc)
        return []
    try:
        subprocess.run(['nginx', '-s', 'reopen'], timeout=10, check=False)
    except Exception as exc:
        log('nginx reopen failed: %s' % exc)

    lines = []
    try:
        with open(ROT, 'r', encoding='utf-8', errors='replace') as handle:
            lines = handle.read().splitlines()
    except OSError as exc:
        log('read %s failed: %s' % (ROT, exc))
    finally:
        try:
            os.remove(ROT)
        except OSError:
            pass
    return lines


def set_path(day):
    return os.path.join(SETS, day + '.txt')


def load_set(day):
    """当天见过的哈希 -> 版本。文件是 '哈希 版本' 一行一条。"""
    entries = {}
    try:
        with open(set_path(day), 'r', encoding='utf-8') as handle:
            for line in handle:
                parts = line.split()
                if len(parts) == 2:
                    entries[parts[0]] = parts[1]
    except OSError:
        pass
    return entries


def save_set(day, entries):
    os.makedirs(SETS, exist_ok=True)
    path = set_path(day)
    tmp = path + '.tmp'
    with open(tmp, 'w', encoding='utf-8') as handle:
        for key in sorted(entries):
            handle.write('%s %s\n' % (key, entries[key]))
    os.replace(tmp, path)


def load_json(path):
    try:
        with open(path, 'r', encoding='utf-8') as handle:
            return json.load(handle)
    except Exception:
        return None


def save_json(path, payload):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + '.tmp'
    with open(tmp, 'w', encoding='utf-8') as handle:
        json.dump(payload, handle, ensure_ascii=False, indent=2, sort_keys=True)
        handle.write('\n')
    os.replace(tmp, path)


def main():
    lines = rotate()

    fresh = {}
    for raw in lines:
        parts = raw.split()
        if len(parts) != 3:
            continue
        day, key, version = parts
        if not DAY_RE.match(day) or not KEY_RE.match(key):
            continue
        if not VER_RE.match(version):
            version = 'unknown'
        fresh.setdefault(day, {})[key] = version

    for day in sorted(fresh):
        entries = load_set(day)
        entries.update(fresh[day])
        save_set(day, entries)
        log('merged %d request(s) into %s -> %d machine(s)' % (len(fresh[day]), day, len(entries)))

    if not lines:
        log('no new ping requests')

    # 汇总：把还留着集合的天重算一遍，历史天数沿用已经算好的计数
    payload = load_json(OUT) or {}
    days = payload.get('days', {})

    present = []
    if os.path.isdir(SETS):
        present = sorted(name[:-4] for name in os.listdir(SETS) if name.endswith('.txt'))

    for day in present:
        entries = load_set(day)
        versions = {}
        for version in entries.values():
            versions[version] = versions.get(version, 0) + 1
        days[day] = {'users': len(entries), 'versions': versions}

    save_json(OUT, {
        'generatedAt': datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
        'days': days,
    })

    # **先落盘再删集合** —— 顺序反了的话，写盘失败就等于把计数丢了
    cutoff = (datetime.now(timezone.utc) - timedelta(days=KEEP_DAYS - 1)).strftime('%Y-%m-%d')
    for day in present:
        if day < cutoff:
            try:
                os.remove(set_path(day))
                log('dropped raw set for %s (kept count=%d)' % (day, days.get(day, {}).get('users', 0)))
            except OSError:
                pass

    today = datetime.now(timezone.utc).strftime('%Y-%m-%d')
    log('today %s: %d machine(s)' % (today, days.get(today, {}).get('users', 0)))
    return 0


if __name__ == '__main__':
    sys.exit(main())
