# RankPeek

[中文](README.md) · [Windows downloads](https://github.com/wxl11071123/rankpeek/releases/tag/v2.0.0) · [Issues](https://github.com/wxl11071123/rankpeek/issues) · [Legacy 1.x source](https://github.com/wxl11071123/rankpeek/tree/legacy-v1)

RankPeek is a Windows companion for League of Legends with a Chinese interface. Version 2.0 is a native Rust rewrite. Use it to review match history, compare ranked and ARAM Mayhem performance, or explore augment combinations and item builds.

![Offline ARAM Mayhem recommendations for Ashe](docs/haidou.png)

## Get started

Choose the installer for regular use or the single-file portable executable for a shared PC. Exit the old app, including the tray icon, before upgrading from 1.x. Both Windows x64 binaries are unsigned. Verify their SHA-256 hashes against the release notes. The portable app also writes local data.

The League client is required for live features. The built-in recommendations work offline. In ARAM Mayhem, use Tab to view the panel and F6 to switch between three and four choices. Screen recognition can make mistakes. Selections can be corrected manually.

Recommendations use historical observations from 3,899,792 matches on the Ionia server in patch 16.24. They do not establish causation. RP ratings are independent estimates for personal review, not official ranks or matchmaking scores.

## Explore the code

- [Ranked performance](crates/rp-business/src/legacy_frontend/rp_index.rs)
- [ARAM Mayhem calibration](crates/rp-client/src/bp_strength.rs), [score mapping](crates/rp-client/src/sea_index.rs) and [comparison charts](crates/rp-app/src/pages/rp_panel.rs)
- [Recommendation engine](crates/rp-recommend), [capture](crates/rp-capture), [OCR](crates/rp-ocr) and [overlay](crates/rp-overlay)
- [Desktop app](crates/rp-app), [game interfaces](crates/rp-client), [storage](crates/rp-store) and [AI integration](crates/rp-business/src/ai)

## Build on Windows x64

Install stable Rust for MSVC, Visual Studio C++ desktop tools and Windows SDK. Run in a PowerShell session with the x64 developer environment loaded. NSIS 3 is only needed for the installer.

~~~powershell
cargo test --locked --workspace
cargo build --locked --release -p rp-app
.\scripts\install-build.ps1 -Exe .\target\release\rankpeek.exe
cargo build --locked --release -p rp-app --features portable --target-dir target-portable
~~~

Some optional checks require external datasets or live services. The repository includes both RP scoring implementations. It excludes raw match databases, credentials, private configuration and production deployment details. Identifiers in test samples have been replaced. Local builds are not expected to be byte-identical to official builds.

## Network and privacy

Self-built clients use reserved .invalid domains by default. For announcements and feedback set RANKPEEK_API to an HTTPS origin without a trailing slash at build time. For updates set RANKPEEK_CDN and RANKPEEK_MIRROR to HTTPS directories with trailing slashes.

Features can contact game services, OP.GG, announcement, update and recommendation endpoints. AI analysis sends relevant data to your chosen provider when used. Please remove sensitive details before sharing logs.

Official builds send daily activity counts using a rotating random token, UTC date and app version. Set RANKPEEK_DAILY_ACTIVE=0 before starting to opt out. Public builds default to no daily endpoint. Maintainers may set RANKPEEK_DAILY_URL at compile time. See [implementation](crates/rp-business/src/daily.rs).

[AGPL-3.0-or-later](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

RankPeek is an independent project and is not affiliated with Riot Games or Tencent.
