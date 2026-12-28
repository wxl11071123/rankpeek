//! 真实客户端冒烟：启动 LcuWatcher，等首连成功，打印脱敏状态。
//!
//! 运行（先加载构建环境）：`. .\scripts\env.ps1; cargo run -p rp-client --example lcu_smoke`
//! token 不会出现在任何输出里。

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use rp_client::LcuWatcher;

fn mask_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    match chars.len() {
        0 => "—".to_owned(),
        1..=2 => "***".to_owned(),
        len => format!("{}{}***{}", chars[0], chars[1], chars[len - 1]),
    }
}

fn main() {
    let (tx, rx) = channel();
    let watcher = LcuWatcher::start(tx);
    let deadline = Instant::now() + Duration::from_secs(8);

    let mut connected_at: Option<Instant> = None;
    while Instant::now() < deadline {
        if let Ok(snapshot) = rx.recv_timeout(Duration::from_millis(250)) {
            let account = snapshot
                .summoner
                .as_ref()
                .map(|summoner| mask_name(&summoner.display_name))
                .unwrap_or_else(|| "—".to_owned());
            let champ_select = snapshot.champ_select.as_ref().map(|session| {
                format!(
                    "my={} enemy={} timer={} pick_in_progress={}",
                    session.my_team.len(),
                    session.their_team.len(),
                    session.timer_phase,
                    session.is_pick_in_progress
                )
            });
            println!(
                "state={:?} phase={} account={} queue={:?} champ_select={:?} pid={:?} port={:?} attempts={} revision={}",
                snapshot.state,
                snapshot.phase,
                account,
                snapshot.queue_id,
                champ_select,
                snapshot.lcu_pid,
                snapshot.port,
                snapshot.connection_attempts,
                snapshot.revision
            );
            if snapshot.state.is_connected() {
                connected_at.get_or_insert_with(Instant::now);
            }
        }
        if let Some(at) = connected_at {
            if at.elapsed() > Duration::from_secs(2) {
                break;
            }
        }
    }

    let latest = watcher.latest();
    println!(
        "latest: state={:?} phase={} level={:?} queue={:?}",
        latest.state,
        latest.phase,
        latest.summoner.as_ref().map(|summoner| summoner.level),
        latest.queue_id
    );
    if let Some(summoner) = latest.summoner.as_ref() {
        println!(
            "summoner: gameName={} tagLine={} level={} profileIconId={}",
            summoner.game_name, summoner.tag_line, summoner.level, summoner.profile_icon_id
        );
        println!("ranked: {:?}", latest.ranked);
        let icon_path = format!(
            "/lol-game-data/assets/v1/profile-icons/{}.jpg",
            summoner.profile_icon_id
        );
        match watcher.fetch_game_asset(&icon_path) {
            Some(bytes) => println!("avatar: path={} bytes={}", icon_path, bytes.len()),
            None => println!("avatar: 不可用（{icon_path}）"),
        }
    } else {
        println!("summoner: 当前未登录/未连接");
    }
    // 演示首页"刷新连接"按钮：request_refresh 非阻塞，watcher 重拉后发布新 revision。
    let before_refresh = watcher.latest();
    watcher.request_refresh();
    let mut after_refresh = before_refresh.clone();
    let refresh_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < refresh_deadline {
        if let Ok(snapshot) = rx.recv_timeout(Duration::from_millis(100)) {
            if snapshot.revision > before_refresh.revision {
                after_refresh = snapshot;
                break;
            }
        }
    }
    println!(
        "refresh: revision {} -> {} ranked_before={:?} ranked_after={:?}",
        before_refresh.revision,
        after_refresh.revision,
        before_refresh.ranked,
        after_refresh.ranked
    );
    if let Some(data) = watcher.live_game_data() {
        println!(
            "live2999: mode={} time={:.1} players={} local={:?}",
            data.game_mode,
            data.game_time,
            data.players.len(),
            data.local_player()
                .map(|player| (player.champion_name.as_str(), player.level))
        )
    } else {
        println!("live2999: 当前不可用（未进对局）")
    }
}
