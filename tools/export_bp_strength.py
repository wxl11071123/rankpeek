"""Run before sea_percentiles.py to rebuild the BP scoring assets from the local, frozen 16.24 research directory."""

from pathlib import Path
import sys, json

root = Path(sys.argv[1])
sys.path.insert(0, str(root / "tools"))
from rp1624_strength_roles import *
from rp1624_strength_builds import core
from scipy.special import ndtr

dest = Path(__file__).resolve().parents[1] / "crates/rp-client/fixtures"


def output(name, data):
    (dest / name).write_text(
        json.dumps(data, separators=(",", ":"), allow_nan=False) + "\n", encoding="utf8"
    )


def current():
    ref = get("reference")
    roles = get("weights")["roles"]
    fit = get("bounded")
    p = get("bridge")
    rows = get("reference")["heroes"]
    weights = np.array(fit["weights"], "f4")
    lookup = np.zeros(2048, "i4")
    for k, v in roles.items():
        lookup[int(k)] = v
    means = np.zeros((4096, 14))
    rates = np.zeros(2048)
    for k, h in rows.items():
        means[int(k) * 2 : int(k) * 2 + 2] = [h["loss"], h["win"]]
        rates[int(k)] = h["wr"]
    lut = np.zeros(65536, "i1")
    for i, l in enumerate(core):
        lut[l] = i + 1
    d = readonly(DB)
    parts = []
    q = d.execute(
        "select g.duration,g.players,x.data from extra x join games g using(game_id) where version like '16.24.%' and g.creation+g.duration*1000+60000<? order by x.game_id",
        (ref["bounds"][0],),
    )
    while batch := q.fetchmany(15000):
        durations, b, x = zip(*batch)
        b = np.frombuffer(b"".join(b), "u1").reshape(-1, 954)[:, 4:].reshape(-1, 10, 95)
        x = np.frombuffer(b"".join(x), "<u4").reshape(-1, 10, 20)

        def read(i, n):
            return b[:, :, i : i + n].view("<u" + str(n)).squeeze(-1)

        u = read(44, 8) ^ read(52, 8)
        gold = read(60, 4)
        damage = read(75, 4).astype("f8") + read(79, 4) + read(83, 4)
        dur = np.array(durations)[:, None]
        ok = (
            (u != 0)
            & (gold > 0)
            & (gold < 500000)
            & (damage < 3000000)
            & (x[:, :, :7].max(2) < 3000000)
        ).all(1) & (dur[:, 0] <= 7200)
        order = np.argsort(b[:, :, 2], axis=1, kind="stable")

        def take(a):
            return np.take_along_axis(a, order, axis=1)[ok]

        def share(a):
            a = take(a).reshape(-1, 2, 5).astype("f8")
            return (a / np.maximum(a.sum(2, keepdims=True), 1)).reshape(-1, 10)

        dur = dur[ok]
        mins = dur / 60.0
        k = take(read(69, 2))
        a = take(read(73, 2))
        kp = (k + a) / np.maximum(k.reshape(-1, 2, 5).sum(2).repeat(5, axis=1), 1)
        ds = share(damage)
        gs = share(gold)
        z = np.stack(
            [
                ds,
                gs,
                np.minimum(ds / gs, 4),
                kp,
                take(read(71, 2)) / mins,
                *[share(x[:, :, j]) for j in range(4)],
                share(read(91, 4)),
                take(x[:, :, 4]) / dur,
                share(x[:, :, 5]),
                k / mins,
                a / mins,
            ],
            axis=2,
        ).astype("f4")
        h = take(read(0, 2))
        key = h * 2 + take(b[:, :, 3] & 1)
        v = np.rint(30 * np.clip((z - means[key]) / ref["sd"], -3, 3)).astype("f4")
        score = np.einsum("ijk,ijk->ij", v, weights[lookup[h], 1:]) / 30
        items = np.sort(b[:, :, 16:44].view("<u4"), axis=2)
        typ = lut[np.minimum(items, 65535)]
        typ[:, :, 1:] *= items[:, :, 1:] != items[:, :, :-1]
        votes = np.stack([(typ == i).sum(2) for i in range(1, 5)], axis=2)
        lead = votes.max(2)
        style = take(
            np.where(
                (lead >= 2) & ((votes == lead[:, :, None]).sum(2) == 1),
                votes.argmax(2) + 1,
                0,
            )
        )
        k = (key.astype("i4") * 4 + np.searchsorted([14, 18, 23], dur / 60)) * 5 + style
        parts.append((score, key, k))
    d.close()
    x, key, k = [np.concatenate(a) for a in zip(*parts)]
    assert x.size == sum(h["n"] for h in rows.values())
    print("reference rows", x.size)
    knots, vals = calibrate(x, key, np.ones(len(x), bool))
    norm = apply(x.ravel(), key.ravel(), knots, vals)
    bins = np.rint((np.clip(norm, -2.6, 2.6) + 2.6) * 50).astype("i4")
    hist = np.bincount(
        k.ravel() * 261 + bins, minlength=(k.max() // 5 + 1) * 5 * 261
    ).reshape(-1, 5, 261)

    def cdf(h, p, w):
        return (np.cumsum(h, axis=-1) - 0.5 * h + w * p) / (
            h.sum(-1, keepdims=True) + w
        )

    parent = cdf(hist.sum(1), ndtr(np.arange(261) / 50 - 2.6), 350)
    group = cdf(hist, parent[:, None, :], 300)
    group[:, 0, :] = parent
    table = ndtri(np.clip(group, 0.005, 0.995)).reshape(-1, 261)
    data = bytearray()
    heroes = {}
    for s, h in rows.items():
        i = int(s)
        heroes[s] = dict(
            wr=h["wr"], means=[h["loss"], h["win"]], role=roles[s], offset=len(data)
        )
        data.extend(knots[i * 2 : i * 2 + 2].astype("<f4").tobytes())
        data.extend(
            np.rint(table[i * 40 : i * 40 + 40] * 10000).astype("<i2").tobytes()
        )
    (dest / "bp24.bin").write_bytes(data)
    output(
        "bp24.json",
        dict(
            heroes=heroes,
            sd=ref["sd"],
            weights=fit["weights"],
            scale=fit["scale"],
            event_sd=p["scale_full"],
            center=0.0,
            spread=1.0,
            items=core,
            values=vals.tolist(),
        ),
    )


if __name__ == "__main__":
    current()
