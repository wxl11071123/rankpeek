//! Percentile lookup and deterministic personal card copy. See tools/sea_percentiles.py.
use std::sync::OnceLock;
pub const LABELS: [&str; 7] = [
    "伤害转化",
    "输出表现",
    "团队参与",
    "生存能力",
    "承伤表现",
    "控制贡献",
    "保护贡献",
];
const LINES: [&str; 23] = [
    "把经济变成伤害的大师",
    "吃的是草，挤的是奶",
    "接下来表演把血条变消失",
    "英雄联盟里有城墙",
    "活着才有输出，你深谙此道",
    "对面 ID 为什么是眩晕？",
    "喂呜喂呜，救护车来了！",
    "哪里有架打，哪里就有你",
    "人头收割机",
    "六边形战士",
    "尽力了，真的尽力了",
    "今天也是被命运眷顾的一天",
    "又肉又有输出，这合理吗？",
    "你以为我开了？其实是没关",
    "助攻大师",
    "自爆卡车",
    "3，2，1，开团！",
    "移动泉水",
    "游戏就是要笑着玩",
    "我已经参透了海斗！",
    "峡谷首富",
    "舍己为人",
    "平平淡淡才是真",
];
#[derive(Clone, Debug)]
pub struct Analysis {
    pub rank: f64,
    pub metrics: [Option<f64>; 7],
    pub comment: &'static str,
    pub wins: usize,
    pub kda: f64,
}
fn percentile(i: usize, n: usize, value: f64) -> Option<f64> {
    if n < 5 {
        return None;
    }
    static DATA: OnceLock<Vec<[Vec<f64>; 3]>> = OnceLock::new();
    let table = DATA.get_or_init(|| {
        serde_json::from_str(include_str!("../fixtures/sea_percentiles.json"))
            .expect("sea reference")
    });
    let row = &table[i][if n < 15 {
        0
    } else if n < 30 {
        1
    } else {
        2
    }];
    let l = row.partition_point(|x| *x < value);
    let r = row.partition_point(|x| *x <= value);
    let position = if l != r {
        (l + r - 1) as f64 / 2.
    } else if l == 0 {
        0.
    } else if l == row.len() {
        1000.
    } else {
        (l - 1) as f64 + (value - row[l - 1]) / (row[l] - row[l - 1])
    };
    Some((position / 10.).clamp(0.1, 99.9))
}
fn evaluate(g: usize, c: usize, wins: usize, values: [f64; 14]) -> ([Option<f64>; 14], usize) {
    let p: [Option<f64>; 14] = std::array::from_fn(|i| {
        percentile(
            i,
            if matches!(i, 4 | 5 | 6 | 7 | 11 | 13) {
                c
            } else {
                g
            },
            values[i],
        )
    });
    let [rank, conversion, out, kp, life, tank, cc, protect, kills, assists, gold, heal, shield, alive] =
        p.map(|x| x.unwrap_or(50.));
    let wr = wins as f64 / g as f64;
    let mut best = (0., 22);
    let mut offer = |index, s: f64| {
        if s > best.0 {
            best = (s, index)
        }
    };
    if g >= 10 {
        if rank >= 90. && wr >= 0.67 {
            return (p, 19);
        }
        if rank >= 75. && wr <= 0.4 {
            return (p, 10);
        }
        if (35.0..=65.).contains(&rank) && wr >= 0.65 {
            return (p, 11);
        }
    }
    if p[1..8].iter().all(|x| x.is_some_and(|x| x >= 55.)) {
        return (p, 9);
    }
    for (i, a, b) in [
        (1, 100. - gold, out),
        (4, life, out),
        (12, tank, out),
        (13, kills, life),
        (14, assists, 100. - kills),
        (15, out, 100. - life),
        (16, cc, tank),
        (17, heal, shield),
        (21, 100. - life, kp.min(tank.max(cc).max(protect))),
    ] {
        if a >= 75. && b >= 75. {
            offer(i, a + b);
        }
    }
    for (i, x) in [
        (0, conversion),
        (2, out),
        (3, tank),
        (5, cc),
        (6, protect),
        (7, kp),
        (8, kills),
        (18, life.min(alive)),
        (20, gold),
    ] {
        if x >= 85. {
            offer(i, x);
        }
    }
    (p, best.1)
}
pub(super) fn analyze(r: &super::Rating, z: [f64; 14], wins: usize, kda: f64) -> Option<Analysis> {
    let (p, i) = evaluate(
        r.games,
        r.games,
        wins,
        [
            r.strength?,
            z[2],
            z[0],
            z[3],
            -(z[4] + z[10]) * 0.5,
            (z[5] + z[6]) * 0.5,
            z[7],
            (z[8] + z[9]) * 0.5,
            z[12],
            z[13],
            z[1],
            z[8],
            z[9],
            -z[10],
        ],
    );
    Some(Analysis {
        rank: p[0]?,
        metrics: std::array::from_fn(|i| p[i + 1]),
        comment: LINES[i],
        wins,
        kda,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_fields_cannot_generate_protection_or_tank_tags() {
        let (p, i) = evaluate(12, 0, 6, [0.; 14]);
        assert!(p[4..8].iter().all(Option::is_none));
        assert!(![3, 4, 5, 6, 12, 13, 15, 16, 17, 18, 21].contains(&i));
    }
    #[test]
    fn city_wall() {
        let mut v = [0.; 14];
        v[5] = 10.;
        assert_eq!(LINES[evaluate(30, 30, 15, v).1], "英雄联盟里有城墙");
    }
    #[test]
    #[ignore = "run tools/sea_percentiles.py first"]
    fn replay_cards() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../artifacts/sea-study/anonymous.f32"
        ))
        .unwrap();
        let mut counts = [0usize; 23];
        let mut bins = [[0usize; 10]; 7];
        for bytes in data.chunks_exact(68) {
            let a: [f64; 17] = std::array::from_fn(|i| {
                f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()) as f64
            });
            let (p, i) = evaluate(
                a[0] as usize,
                a[1] as usize,
                a[2] as usize,
                a[3..].try_into().unwrap(),
            );
            counts[i] += 1;
            for (b, x) in bins.iter_mut().zip(&p[1..8]) {
                if let Some(x) = x {
                    b[(x / 10.) as usize] += 1;
                }
            }
        }
        println!("counts {counts:?} bins {bins:?}");
        assert!(!counts.contains(&0));
    }
}
