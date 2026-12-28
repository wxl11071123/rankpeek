use super::*;
#[test]
fn known() {
    let a = bundled().hero(22).unwrap();
    let r = a.recommend(&[2087], Weights::default());
    assert_eq!(r.current, Count { n: 52034, w: 32068 });
    let best = r.candidates[0].id as u16;
    assert_eq!(
        r.star(
            &[best, r.candidates[1].id as u16, r.candidates[2].id as u16],
            1
        ),
        Some(best)
    );
    assert!(r.star(&[best, 1388, 0], 1).is_none());
    assert!(r
        .candidates
        .iter()
        .any(|e| e.basis.is_empty() && e.single == e.count));
    for e in &r.candidates {
        assert_eq!(e.delta, e.count.rate() - a.base.rate());
    }
    let bad: Vec<_> = r
        .candidates
        .iter()
        .filter(|c| c.delta < 0.)
        .take(4)
        .map(|c| c.id as u16)
        .collect();
    assert_eq!(bad.len(), 4);
    assert_eq!(r.star(&bad, 1), None);
    let hero = bundled().hero(48).unwrap();
    for label in ["地形专家", "屹立不倒", "虚幻武器", "科学狂人"] {
        let id = *bundled()
            .catalog
            .augments
            .iter()
            .find(|(_, v)| v.0 == label)
            .unwrap()
            .0 as u16;
        let r = hero.recommend(&[id], Default::default());
        let kit: Vec<_> = r.gear.iter().map(|x| x.id).collect();
        eprintln!("{label} {kit:?}");
        assert_eq!(kit.len(), 6);
        assert!(!(kit.contains(&3153) && (kit.contains(&6653) || kit.contains(&4005))));
    }
}
#[test]
fn decode_every_block() {
    let p = bundled();
    assert_eq!(p.catalog.heroes.len(), 173);
    for h in &p.catalog.heroes {
        let hero = p.hero(h.id as u16).unwrap();
        assert_eq!(hero.recommend(&[], Weights::default()).gear.len(), 6);
    }
}

#[test]
fn exact_featured_build_and_dynamic_live_core() {
    let hero = bundled().hero(22).unwrap();
    let (ids, count) = hero.featured(3, 1).pop().unwrap();
    let r = hero.recommend(&ids, Default::default());
    assert_eq!(hero.featured_build(&ids, Default::default()).current, count);
    assert!(r.core.len() <= 2);
    assert_eq!(r.gear.len(), 6);
    assert!(r.candidate_core.len() < ids.len());
    assert!(!r.candidates.is_empty());
    assert!(r.candidates.iter().all(|c| !ids.contains(&(c.id as u16))));
    let cards: Vec<_> = r.candidates.iter().take(3).map(|e| e.id as u16).collect();
    assert!(r
        .star(&cards, ids.len())
        .is_none_or(|id| cards.contains(&id)));
    let mut reversed = ids;
    reversed.reverse();
    let rerun = hero.recommend(&reversed, Default::default());
    assert_eq!(r.gear, rerun.gear);
    assert_eq!(r.candidates, rerun.candidates);
}
#[test]
fn six_items_even_at_weight_extremes() {
    let p = bundled();
    for id in &p.catalog.heroes {
        let h = p.hero(id.id as u16).unwrap();
        for row in h.rows.values() {
            for w in [0, 20, 100] {
                assert_eq!(h.equipment(row, w).len(), 6);
            }
        }
    }
}
#[test]
fn reject_damaged_block() {
    assert!(pack::decode(&[0, 1, 2], &bundled().hero(22).unwrap().meta).is_err());
}

#[test]
fn dynamic_core_and_per_card_fallback() {
    let mut h = bundled().hero(48).unwrap();
    let ids = [h.id(1), h.id(2), h.id(3), h.id(4), h.id(5)];
    h.rows.retain(|k, _| *k == 0);
    for (k, w) in [
        (1, 400),
        (2, 650),
        (3, 610),
        (4, 430),
        (5, 520),
        (258, 470),
        (515, 760),
        (516, 700),
    ] {
        h.rows.insert(
            k,
            Row {
                count: Count { n: 1000, w },
                items: vec![],
            },
        );
    }
    let r = h.recommend(&ids[..2], Weights::default());
    assert_eq!(r.core, ids[1..2]);
    let r = h.recommend(&ids[..3], Weights::default());
    assert_eq!(r.core, ids[1..3]);
    assert_eq!(
        r.candidates
            .iter()
            .find(|e| e.id == ids[3] as u32)
            .unwrap()
            .basis,
        ids[1..2]
    );
    assert!(r
        .candidates
        .iter()
        .find(|e| e.id == ids[4] as u32)
        .unwrap()
        .basis
        .is_empty());
    h.rows.get_mut(&258).unwrap().count.w = 820;
    assert_eq!(h.recommend(&ids[..3], Weights::default()).core, ids[..2]);
}
