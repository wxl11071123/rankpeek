import os

os.environ["OPENBLAS_NUM_THREADS"] = "1"
import numpy as np, json, sqlite3, numba as nb
from pathlib import Path

import sys

repo = Path(__file__).resolve().parents[1]
base = repo / "crates/rp-client/fixtures"
os.chdir(sys.argv[1])
ref = json.load(open("data/supplement-1624/strength-v2/reference.json"))
cut = ref["bounds"][2]
chunks = []


@nb.njit
def calc(a, k, x):
    out = np.empty(len(x), np.float32)
    for i in range(len(x)):
        row = a[k[i]]
        b = np.searchsorted(row, x[i])
        if b == 0:
            out[i] = 0
        elif b == 199:
            out[i] = 198
        else:
            out[i] = b - 1 + (x[i] - row[b - 1]) / (row[b] - row[b - 1])
    return out


def collect():
    global cur
    m = json.load(open(base / "bp24.json"))
    cur = m
    a = (base / "bp24.bin").read_bytes()
    knots = np.zeros((4096, 199), "f4")
    tbl = np.zeros((4096, 4, 5, 261), "i2")
    roles = np.zeros(2048, "i4")
    lut = np.zeros(65536, "i1")
    for j, l in enumerate(m["items"]):
        lut[l] = j + 1
    means = np.zeros((4096, len(m["sd"])))
    rates = np.zeros(2048)
    for s, h in m["heroes"].items():
        i = int(s)
        means[2 * i : 2 * i + 2] = h["means"]
        rates[i] = h["wr"]

        roles[i] = h["role"]
        o = h["offset"]
        knots[2 * i : 2 * i + 2] = np.frombuffer(a, "<f4", 398, o).reshape(2, 199)
        tbl[2 * i : 2 * i + 2] = np.frombuffer(a, "<i2", 10440, o + 1592).reshape(
            2, 4, 5, 261
        )
    w = np.array(m["weights"])
    path = "live-1624/haidou-1624.db"
    d = sqlite3.connect("file:data/" + path + "?mode=ro&immutable=1", uri=True)
    q = d.execute(
        "select g.creation,g.duration,g.players,x.data from extra x join games g using(game_id) where version like '16.24.%' order by x.game_id"
    )
    n = 0
    while rows := q.fetchmany(20000):
        t, dur, b, x = zip(*rows)
        n += len(t)
        if n % 1000000 == 0:
            print(n)
        b = np.frombuffer(b"".join(b), "u1").reshape(-1, 954)[:, 4:].reshape(-1, 10, 95)

        def r(i, l):
            return b[:, :, i : i + l].view("<u" + str(l)).squeeze(-1)

        u = r(44, 8) ^ r(52, 8)
        select = (u ^ (u >> 32)) % 16 == 2
        gold = r(60, 4)
        dm = r(75, 4).astype("f8") + r(79, 4) + r(83, 4)
        dur = np.asarray(dur)
        t = np.asarray(t)
        team = b[:, :, 2]
        flags = b[:, :, 3]
        y = flags & 1
        h = r(0, 2)
        ok = (
            (
                (u != 0)
                & (gold > 0)
                & (gold < 500000)
                & (dm < 3000000)
                & (h > 0)
                & (h < 2048)
                & ((flags & 26) == 0)
            ).all(1)
            & (dur >= 480)
            & (dur <= 7200)
        )

        x = np.frombuffer(b"".join(x), "<u4").reshape(-1, 10, 20)
        ok &= x[:, :, :7].max((1, 2)) < 3000000
        i, j = np.nonzero(select & ok[:, None])
        my = team[i] == team[i, j, None]

        def total(z):
            return np.maximum((z[i] * my).sum(1), 1)

        def share(z):
            return z[i, j] / total(z)

        hero = h[i, j]
        win = y[i, j]
        key = hero * 2 + win
        mins = dur[i] / 60.0
        k = r(69, 2)
        s = r(73, 2)
        ds = share(dm)
        gs = share(gold)
        z = [
            ds,
            gs,
            np.minimum(ds / gs, 4),
            (k[i, j] + s[i, j]) / total(k),
            r(71, 2)[i, j] / mins,
        ]
        z.extend(share(x[:, :, l]) for l in range(4))
        z.append(share(r(91, 4)))
        z.extend([x[i, j, 4] / dur[i], share(x[:, :, 5])])
        z.extend([k[i, j] / mins, s[i, j] / mins])
        z = np.clip((np.stack(z, 1).astype("f4") - means[key]) / m["sd"], -3, 3)

        raw = (np.rint(z * 30) * w[roles[hero], 1:]).sum(1) / 30
        v = np.interp(calc(knots, key, raw), np.arange(199), m["values"])
        bins = np.rint((v.clip(-2.6, 2.6) + 2.6) * 50).astype(int)
        items = np.sort(b[i, j, 16:44].view("<u4"), axis=1)
        ty = lut[items.clip(0, 65535)]
        ty[:, 1:] *= items[:, 1:] != items[:, :-1]
        votes = np.stack([(ty == l).sum(1) for l in range(1, 5)], 1)
        lead = votes.max(1)
        style = np.where(
            (lead >= 2) & ((votes == lead[:, None]).sum(1) == 1), votes.argmax(1) + 1, 0
        )
        perf = (
            tbl[key, np.searchsorted([840, 1080, 1380], dur[i]), style, bins]
            / 10000
            / m["event_sd"]
        )
        val = (
            perf
            + w[0, 0]
            * np.rint(60 * (win - rates[hero]))
            / 30
            / m["scale"]
            / m["event_sd"]
        )
        chunks.append(
            (
                u[i, j],
                t[i],
                t[i] + dur[i] * 1000 + 60000,
                win,
                z.astype("f4"),
                val,
                np.ones(len(i)),
            )
        )
    d.close()
    print("done", n)


collect()
u, t, end, y, p, v, w = [np.concatenate(a) for a in zip(*chunks)]
del chunks
idx = np.lexsort((t, u))
u, t, end, y, p, v, w = [a[idx] for a in (u, t, end, y, p, v, w)]


@nb.njit
def run(cut):
    res = np.zeros((300000, 17))
    i = 0
    r = 0
    while i < len(u):
        a = i
        while i < len(u) and u[i] == u[a] and t[i] < cut:
            i += 1
        j = i
        while i < len(u) and u[i] == u[a]:
            i += 1
        if i == j:
            continue
        last = t[j]
        games = 0
        total = 0.0
        score = 0.0
        wins = 0
        current = 0
        z = np.zeros(14)
        fresh = np.zeros(14)
        for k in range(j - 1, a - 1, -1):
            if end[k] >= last:
                continue
            last = t[k]
            games += 1
            total += w[k]
            score += v[k] * w[k]
            wins += y[k]
            current += int(w[k] == 1)
            z += p[k] * w[k]
            if w[k] == 1:
                fresh += p[k]
            if games == 30:
                break
        if games < 5:
            continue
        z /= total
        fresh /= max(1, current)
        # Extra fields in patch 24 only. Do not substitute zero for missing stats.
        res[r, :] = np.array(
            [
                games,
                current,
                wins,
                score / (4 + total),
                z[2],
                z[0],
                z[3],
                -(fresh[4] + fresh[10]) * 0.5,
                (z[5] + z[6]) * 0.5 * total / max(1, current),
                z[7] * total / max(1, current),
                (fresh[8] + fresh[9]) * 0.5,
                z[12],
                z[13],
                z[1],
                z[8] * total / max(1, current),
                z[9],
                -z[10] * total / max(1, current),
            ]
        )
        r += 1
    return res[:r]


valid = run(ref["bounds"][1])
cur["center"] = float(valid[:, 3].mean())
cur["spread"] = float(valid[:, 3].std())
(base / "bp24.json").write_text(json.dumps(cur, separators=(",", ":")) + "\n")
a = run(cut)
a[:, 3] = (a[:, 3] - cur["center"]) / cur["spread"]
# Calibrate survival and protection with 16.24 games only, including shields.
# Compare common measures by total games, newer fields by current games.
tables = []
for j in range(3, 17):
    n = a[:, 1 if j in (7, 8, 9, 10, 14, 16) else 0]
    group = []
    for low, high in [(5, 15), (15, 30), (30, 31)]:
        v = a[(n >= low) & (n < high), j]
        print(j, low, len(v), np.percentile(v, [5, 50, 95]))
        group.append(np.quantile(v, np.linspace(0, 1, 1001)).round(6).tolist())
    tables.append(group)
(base / "sea_percentiles.json").write_text(
    json.dumps(tables, separators=(",", ":")) + "\n"
)
out = repo / "artifacts" / "sea-study"
out.mkdir(exist_ok=True, parents=True)
a.astype("<f4").tofile(out / "anonymous.f32")
print("players", len(a))
