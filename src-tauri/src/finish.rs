//! What happens once the queue is done: a sound, the folder of the last file opens, the
//! computer goes to sleep. Sleep comes after a countdown the user can stop, and
//! only when everything worked out and nothing new has begun.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::{binaries, config, desktop};

/// The queue is done; the window plays the sound if it is asked to.
pub const EVT_FINISHED: &str = "queue:finished";
/// Seconds until the computer sleeps, or null when it no longer will.
pub const EVT_SLEEP: &str = "sleep:countdown";
const COUNTDOWN: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WhenFinished {
    pub sound: bool,
    pub open_folder: bool,
    pub sleep: bool,
}

/// How one run of the queue went.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    pub done: usize,
    pub failed: usize,
    pub cancelled: usize,
    /// The last finished file.
    pub file: Option<PathBuf>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub sound: bool,
    pub show: Option<PathBuf>,
    pub sleep: bool,
}

/// Decides what to do. A queue the user cancelled as a whole ends quietly.
pub fn plan(want: WhenFinished, t: &Tally) -> Plan {
    Plan {
        sound: want.sound && t.done + t.failed > 0,
        show: t.file.clone().filter(|_| want.open_folder && t.done > 0),
        sleep: want.sleep && t.done > 0 && t.failed == 0 && t.cancelled == 0,
    }
}

/// The countdown. Each start and stop raises the number, so that a countdown
/// that was replaced or stopped cannot come to its end.
pub struct Countdown {
    current: Mutex<u64>,
    second: Duration,
    sleep: fn() -> std::io::Result<()>,
}

/// Does nothing to the computer; the app itself puts in the real thing.
impl Default for Countdown {
    fn default() -> Self {
        Countdown::new(Duration::from_secs(1), || Ok(()))
    }
}

impl Countdown {
    pub fn new(second: Duration, sleep: fn() -> std::io::Result<()>) -> Self {
        Countdown { current: Mutex::new(0), second, sleep }
    }
}

/// Stops the countdown: the user said so, or there is something new to do.
pub fn stop<R: Runtime>(app: &AppHandle<R>) {
    *app.state::<Countdown>().current.lock().unwrap() += 1;
    let _ = app.emit(EVT_SLEEP, None::<u32>);
}

/// Acts on a finished queue. `idle` is asked once more before the computer sleeps.
pub fn queue_ended<R: Runtime>(app: &AppHandle<R>, want: WhenFinished, tally: &Tally, idle: fn(&AppHandle<R>) -> bool) {
    let plan = plan(want, tally);
    let _ = app.emit(EVT_FINISHED, plan.sound);
    if let Some(file) = plan.show {
        tauri::async_runtime::spawn(async move {
            let bins = binaries::get(false).await;
            let _ = tauri::async_runtime::spawn_blocking(move || desktop::reveal(&file, &bins)).await;
        });
    }
    if plan.sleep {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { count_down(app, idle).await });
    }
}

async fn count_down<R: Runtime>(app: AppHandle<R>, idle: fn(&AppHandle<R>) -> bool) {
    let c = app.state::<Countdown>();
    let own = {
        let mut n = c.current.lock().unwrap();
        *n += 1;
        *n
    };
    for left in (1..=COUNTDOWN).rev() {
        if *c.current.lock().unwrap() != own {
            return;
        }
        let _ = app.emit(EVT_SLEEP, Some(left));
        tokio::time::sleep(c.second).await;
    }
    if *c.current.lock().unwrap() != own {
        return;
    }
    let _ = app.emit(EVT_SLEEP, None::<u32>);
    if idle(&app) {
        let sleep = c.sleep;
        if let Ok(Err(e)) = tauri::async_runtime::spawn_blocking(sleep).await {
            let _ = app.emit("app:error", e.to_string());
        }
    }
}

/// The setting in a config from `load_config`.
pub fn wanted(cfg: &serde_json::Value) -> WhenFinished {
    WhenFinished::deserialize(&cfg[config::WHEN_FINISHED]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const ALL: WhenFinished = WhenFinished { sound: true, open_folder: true, sleep: true };

    fn tally(done: usize, failed: usize, cancelled: usize) -> Tally {
        Tally { done, failed, cancelled, file: (done > 0).then(|| "/out/a".into()) }
    }

    #[test]
    fn sleep_needs_a_run_without_failures_or_cancelled_downloads() {
        assert_eq!(plan(ALL, &tally(3, 0, 0)), Plan { sound: true, show: Some("/out/a".into()), sleep: true });
        for t in [tally(3, 1, 0), tally(3, 0, 1), tally(0, 1, 0), tally(0, 0, 2), tally(0, 0, 0)] {
            assert!(!plan(ALL, &t).sleep, "{t:?}");
        }
        assert_eq!(plan(ALL, &tally(0, 0, 2)), Plan::default(), "all cancelled: silence");
        assert_eq!(plan(WhenFinished::default(), &tally(3, 0, 0)), Plan::default(), "off by default");
    }

    #[test]
    fn the_countdown_ends_in_sleep_only_if_nothing_stops_it() {
        static SLEPT: AtomicUsize = AtomicUsize::new(0);
        static IDLE: AtomicBool = AtomicBool::new(false);
        let count = || {
            SLEPT.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let app = tauri::test::mock_builder()
            .manage(Countdown::new(Duration::from_millis(10), count))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let h = app.handle();
        let rest = |ms| std::thread::sleep(Duration::from_millis(ms));
        let slept = || SLEPT.load(Ordering::SeqCst);
        let sleep = WhenFinished { sleep: true, ..Default::default() };
        let end = |want| queue_ended(h, want, &tally(1, 0, 0), |_| IDLE.load(Ordering::SeqCst));
        end(sleep);
        rest(600);
        assert_eq!(slept(), 0, "something is going on");
        IDLE.store(true, Ordering::SeqCst);
        end(WhenFinished::default());
        rest(600);
        assert_eq!(slept(), 0, "not asked for");
        end(sleep);
        rest(100);
        stop(h);
        rest(600);
        assert_eq!(slept(), 0, "stopped");
        end(sleep);
        end(sleep);
        rest(900);
        assert_eq!(slept(), 1, "once, even if two runs end");
    }
}
