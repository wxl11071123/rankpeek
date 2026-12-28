//! The owner can be asleep throughout a match. EOF must wake it without
//! requiring input, a redraw timer or a change in game phase.
use rp_overlay::{ChildSpec, Supervisor, SupervisorConfig, SupervisorEvent};
use std::{sync::mpsc, time::Duration};

#[test]
fn unexpected_child_exit_wakes_owner_after_eof_is_queued() {
    let spec = ChildSpec::new(env!("CARGO_BIN_EXE_ipc-child")).arg("--crash-after-ready");
    let (tx, rx) = mpsc::channel();
    let child = Supervisor::spawn_notifying(SupervisorConfig::new(spec), move || {
        let _ = tx.send(());
    })
    .unwrap();
    rx.recv_timeout(Duration::from_secs(5))
        .expect("no wake on EOF");
    let mut ready = false;
    let mut eof = false;
    while let Some(event) = child.recv(Duration::ZERO) {
        match event {
            SupervisorEvent::Ready { pid } => ready = Some(pid) == child.pid(),
            SupervisorEvent::Eof => eof = true,
            _ => {}
        }
    }
    assert!(ready && eof);
}
