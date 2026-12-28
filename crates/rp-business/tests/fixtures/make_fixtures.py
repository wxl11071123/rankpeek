import json, os, shutil

old = r'C:\Users\ExampleUser\.rankpeek\hextech\aramgg'
dst = r'D:\RankPeek-Rust\crates\rp-business\tests\fixtures'
legacy = os.path.join(dst, 'legacy')
bundle_dir = os.path.join(dst, 'bundle')
os.makedirs(os.path.join(legacy, 'matrix'), exist_ok=True)
os.makedirs(bundle_dir, exist_ok=True)

def load(name):
    with open(os.path.join(old, name), encoding='utf-8') as f:
        return json.load(f)

def dump(obj, path):
    with open(path, 'w', encoding='utf-8', newline='\n') as f:
        json.dump(obj, f, ensure_ascii=False, separators=(',', ':'))
        f.write('\n')

def raw_copy(name, target):
    with open(os.path.join(old, name), 'rb') as src, open(target, 'wb') as out:
        shutil.copyfileobj(src, out)

raw_copy('data-version.txt', os.path.join(legacy, 'data-version.txt'))

defs = load('definitions.json')
wanted = ['1001', '1002', '1238', '2132', '2133', '3063', '3176', '12317']
defs_subset = {k: defs[k] for k in wanted if k in defs}
dump(defs_subset, os.path.join(legacy, 'definitions.json'))

gs = load('global-stats.json')
gs_subset = gs[:8]
dump(gs_subset, os.path.join(legacy, 'global-stats.json'))

ch = load('champions.json')
stats_subset = ch['stats'][:8]
data_subset = [int(row[0]) for row in stats_subset]
champions_subset = {'meta': ch['meta'], 'data': data_subset, 'stats': stats_subset}
dump(champions_subset, os.path.join(legacy, 'champions.json'))

raw_copy(os.path.join('matrix', '1.json'), os.path.join(legacy, 'matrix', '1.json'))
raw_copy(os.path.join('matrix', '157.json'), os.path.join(legacy, 'matrix', '157.json'))
raw_copy('bundle-state.json', os.path.join(legacy, 'bundle-state.json'))

m1 = json.load(open(os.path.join(old, 'matrix', '1.json'), encoding='utf-8'))
m157 = json.load(open(os.path.join(old, 'matrix', '157.json'), encoding='utf-8'))
bundle = {
    'definitions': defs_subset,
    'globalStats': gs_subset,
    'champions': champions_subset,
    'matrices': {'1': m1, '157': m157},
}
dump(bundle, os.path.join(bundle_dir, 'bundle-16.21.6.json'))

readme = '''# 测试夹具来源（只读旧数据副本）

这些夹具来自本机旧版 RankPeek 1.6.1 的本地自采数据包：

- 来源：`C:\\Users\\ExampleUser\\.rankpeek\\hextech\\aramgg\\`（只读复制，未修改内容）
- 数据版本：`16.21.6`（`legacy/data-version.txt`）
- 只取**子集**控制仓库体积：
  - `legacy/definitions.json`：8 条真实强化定义（含 1001/1238/3176/12317 等）
  - `legacy/global-stats.json`：前 8 行真实全局榜（行格式原样保留）
  - `legacy/champions.json`：`meta` 原样 + 前 8 个英雄的 `data`/`stats`
  - `legacy/matrix/1.json`、`legacy/matrix/157.json`：两个完整真实矩阵文件
  - `legacy/bundle-state.json`：真实下载状态文件（`16.21.6`）
- `bundle/bundle-16.21.6.json`：由上述子集拼出的**旧版整包根结构**，用于离线模拟
  `GET {base}/{file}` 的下载、gzip、sha256、原子安装与过期/退避测试；不是新的数据源。

重新生成：见同目录 `make_fixtures.py`（读取旧数据目录，不联网）。
'''
with open(os.path.join(dst, 'README.md'), 'w', encoding='utf-8', newline='\n') as f:
    f.write(readme)

total = 0
for root, _, files in os.walk(dst):
    for name in files:
        total += os.path.getsize(os.path.join(root, name))
print('fixtures written:', dst)
for root, _, files in os.walk(dst):
    for name in sorted(files):
        p = os.path.join(root, name)
        print('  ' + os.path.relpath(p, dst) + ': ' + str(os.path.getsize(p)) + ' bytes')
print('total bytes:', total)