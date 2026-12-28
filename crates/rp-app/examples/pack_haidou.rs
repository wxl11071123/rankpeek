//! Convert the offline rp-hextech-guides report to a small, anonymous UI snapshot.
//! Run with the report and its matching item-spec.json, then the destination path.
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, io::Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let report: Value = serde_json::from_slice(&fs::read(args.next().ok_or("report")?)?)?;
    let spec: Value = serde_json::from_slice(&fs::read(args.next().ok_or("item spec")?)?)?;
    let output = args.next().ok_or("destination")?;
    assert_eq!(report["catalog_checked"], true);
    let mut augments = BTreeMap::new();
    let mut items = BTreeMap::new();
    for a in spec["augments"].as_array().ok_or("augments")? {
        augments.insert(
            a["id"].as_u64().ok_or("augment ID")?,
            (&a["name"], &a["rarity"]),
        );
    }
    for i in spec["items"].as_array().ok_or("items")? {
        for id in i["canonical_ids"].as_array().ok_or("aliases")? {
            items.insert(id.as_u64().ok_or("item ID")?, &i["name"]);
        }
    }
    let mut heroes = vec![];
    for h in report["heroes"].as_array().ok_or("heroes")? {
        let mut builds = vec![];
        for tier in h["tiers"].as_array().ok_or("tiers")? {
            for g in tier["guides"].as_array().ok_or("guides")? {
                if g["status"] != "publishable" {
                    continue;
                }
                let mut gear = vec![];
                for i in g["items"].as_array().ok_or("equipment")? {
                    // Only publish same-combination equipment in this view.
                    if i["source"] != "combo" {
                        continue;
                    }
                    assert_eq!(i["denominator"], g["samples"]);
                    gear.push((&i["item_id"], &i["appearances"]));
                }
                if gear.len() == 6 {
                    builds.push(json!({"ids":g["augment_ids"],"n":g["samples"],"wins":g["wins"],"gear":gear}));
                }
            }
        }
        heroes.push(json!({"id":h["hero_id"],"n":h["overall"]["samples"],"wins":h["overall"]["wins"],"builds":builds}));
    }
    heroes.sort_by_key(|h| std::cmp::Reverse(h["n"].as_u64()));
    let header = json!({"patch":report["patch"],"minimum":report["min_samples"],
        "games":report["cleaning"]["eligible"], "augments":augments, "items":items});
    let mut bytes = serde_json::to_vec(&header)?;
    bytes.pop();
    write!(bytes, ",\"heroes\":[")?;
    for (idx, h) in heroes.iter().enumerate() {
        if idx > 0 {
            bytes.push(b',');
        }
        bytes.push(b'\n');
        serde_json::to_writer(&mut bytes, h)?;
    }
    bytes.extend_from_slice(b"\n]}\n");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?
        .write_all(&bytes)?;
    Ok(())
}
