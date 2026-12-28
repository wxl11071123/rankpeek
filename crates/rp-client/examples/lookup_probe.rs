//! 战绩查询（他人）接口真机验证：按 Riot ID 查账号/资料/段位/最近对局，并打印耗时。
//!
//! 运行（先加载构建环境，本机 LCU 在运行）：
//!   . .\scripts\env.ps1
//!   cargo run -p rp-client --example lookup_probe
//!   cargo run -p rp-client --example lookup_probe -- 测试丙#23456
//!
//! 无参数时先查当前账号自己，再依次尝试「测试乙#12345」「测试丙#23456」；
//! 全部走本机 LCU，不联网、不打印 token。

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use rp_client::{LcuWatcher, QueryError};

fn timed<T: std::fmt::Debug>(
    label: &str,
    call: impl FnOnce() -> Result<T, QueryError>,
) -> Option<T> {
    let started = Instant::now();
    let elapsed = || started.elapsed().as_millis();
    match call() {
        Ok(value) => {
            println!("[{label}] ok {}ms {value:?}", elapsed());
            Some(value)
        }
        Err(error) => {
            println!("[{label}] err {error} ({}ms)", elapsed());
            None
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (tx, rx) = channel();
    let watcher = LcuWatcher::start(tx);
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut latest = None;
    while Instant::now() < deadline {
        if let Ok(snapshot) = rx.recv_timeout(Duration::from_millis(200)) {
            if snapshot.state.is_connected() {
                latest = Some(snapshot);
                break;
            }
        }
    }
    let Some(latest) = latest else {
        eprintln!("LCU 未连接（客户端没开/读不到凭据）");
        std::process::exit(2);
    };

    let own_riot_id = latest.summoner.as_ref().and_then(|summoner| {
        if summoner.game_name.is_empty() {
            None
        } else {
            Some(format!("{}#{}", summoner.game_name, summoner.tag_line))
        }
    });
    println!("own riot id = {own_riot_id:?}");

    if let Some(own_riot_id) = own_riot_id.as_deref() {
        if let Some(account) = timed("lookup(self)", || watcher.lookup_account(own_riot_id)) {
            timed("profile(self)", || watcher.summoner_profile(&account.puuid));
            timed("ranked(self)", || watcher.ranked_stats(&account.puuid));
            if let Some(matches) = timed("matches(self,5)", || {
                watcher.recent_matches(&account.puuid, 5)
            }) {
                for (index, summary) in matches.iter().enumerate() {
                    println!(
                        "  self match[{index}] gameId={} queue={} champ={} win={} kda={}/{}/{} items={:?} spells={:?} perk={:?} team={} duration={}s creation={}",
                        summary.game_id,
                        summary.queue_id,
                        summary.champion_id,
                        summary.win,
                        summary.kills,
                        summary.deaths,
                        summary.assists,
                        summary.items,
                        summary.spells,
                        summary.perk_id,
                        summary.team_id,
                        summary.duration_seconds,
                        summary.game_creation_ms
                    );
                }
            }
        }
    }

    let others: Vec<String> = if args.len() > 1 {
        vec![args[1].clone()]
    } else {
        vec!["测试乙#12345".to_owned(), "测试丙#23456".to_owned()]
    };
    for riot_id in others {
        println!("--- other lookup: {riot_id} ---");
        if let Some(account) = timed(&format!("lookup({riot_id})"), || {
            watcher.lookup_account(&riot_id)
        }) {
            timed(&format!("profile({riot_id})"), || {
                watcher.summoner_profile(&account.puuid)
            });
            timed(&format!("ranked({riot_id})"), || {
                watcher.ranked_stats(&account.puuid)
            });
            timed(&format!("matches({riot_id},3)"), || {
                watcher.recent_matches(&account.puuid, 3)
            });
        }
    }
}
