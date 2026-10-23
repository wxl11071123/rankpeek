# -*- coding: utf-8 -*-
"""生成装备白名单（hextech-item-filter.json）。

    python scripts/devtools/build-hextech-item-filter.py [版本号]

为什么要白名单：组合快照里的"装备推荐"按胜率排，但**装备胜率的样本口径是
"结算时背包里还有它"**，所以排出来的头尾反映的是购买情境而不是装备强度 ——
实测头部全是起始装/小件（守护者战锤 950g、碎裂的护臂 1600g），
尾部全是反制装（死刑宣告 40.0%、巨蛇之牙 44.2%，逆风才买）。
只留"成品装"（可购买 && into 为空 && 总价 >= 1500）之后，推荐胜率从 40%~58%
的散开收成 50.3%~51.7% 的窄带。

**游戏更新后要重跑这个脚本**，否则新装备会因为不在白名单里被静默丢掉。
DDragon 的 item.json 会缓存到本目录（ddragon-items-<版本>.json），
所以重跑不需要联网也能量（只在换版本号时才下载）。

产物写到两处：本目录 + 研究目录（方便两边都能跑）。
"""
import json, os, sys, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_VERSION = '16.20.1'
MIN_GOLD = 1500


def fetch_item_json(version):
    cache = os.path.join(HERE, 'ddragon-items-%s.json' % version)
    if os.path.exists(cache):
        print('用缓存 ' + os.path.basename(cache))
        return json.load(open(cache, encoding='utf-8'))
    url = 'https://ddragon.leagueoflegends.com/cdn/%s/data/zh_CN/item.json' % version
    print('下载 ' + url)
    req = urllib.request.Request(url, headers={'User-Agent': 'Mozilla/5.0'})
    data = json.loads(urllib.request.urlopen(req, timeout=45).read())
    json.dump(data, open(cache, 'w', encoding='utf-8'), ensure_ascii=False)
    return data


def main():
    version = sys.argv[1] if len(sys.argv) > 1 else DEFAULT_VERSION
    data = fetch_item_json(version)
    items = data.get('data', {})
    keep, dropped = [], []
    for key, entry in items.items():
        iid = int(key)
        gold = entry.get('gold') or {}
        total = gold.get('total') or 0
        into = entry.get('into') or []
        if not gold.get('purchasable', True):
            continue
        if into or total < MIN_GOLD:
            dropped.append(iid)
            continue
        keep.append(iid)
    keep.sort()
    out = {
        'source': 'ddragon ' + version,
        'rule': 'purchasable && into 为空 && gold.total >= %d' % MIN_GOLD,
        'keep': keep,
    }
    written = []
    for d in [HERE, r'D:\rankpeek-research\closed-source\2026-10-13\dsh-followup']:
        try:
            os.makedirs(d, exist_ok=True)
            json.dump(out, open(os.path.join(d, 'hextech-item-filter.json'), 'w', encoding='utf-8'),
                      ensure_ascii=False, indent=1)
            written.append(d)
        except Exception as e:
            print('写 %s 失败: %s' % (d, e))
    print('DDragon 物品 %d 件 -> 成品装白名单 %d 件（剔除组件/起始装 %d 件）'
          % (len(items), len(keep), len(dropped)))
    print('已写入: ' + ' / '.join(written))


if __name__ == '__main__':
    main()
