//! The session locked (ext-session-lock): every screen shows its name and
//! how many seconds are left, and after five the session is unlocked by
//! itself, or at once by a press or Enter. Nothing but the lock checks
//! anything here; a lock that unlocks for whoever is there is only for
//! trying the library. With `--keep` it runs on with no window once
//! unlocked, as a lock that stays does, and locks again two seconds
//! later, three times over.
//! `cargo run -p oriel-ui-lock --example lock [-- --keep]`

use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lock::{SessionLock, lock_session, session_lock, unlock_session};

fn screen(o: Output, left: Signal<u32>) -> El {
    col()
        .size(part(1.0), part(1.0))
        .items_center()
        .justify_center()
        .gap(12.0)
        .background(Color::hex(0x1e1e2e))
        .color(Color::hex(0xcdd6f4))
        .on_click(|_| unlock_session())
        .on_key(|k| {
            let enter = k.is(Keysym::Return);
            if enter {
                unlock_session();
            }
            enter
        })
        .child(text(format!("Locked: {}", o.name)).font_size(32.0).bold())
        .child(text(move || format!("Unlocked in {} s", left.get())).font_size(18.0))
        .any()
}

fn lock(left: Signal<u32>) {
    left.set(5);
    lock_session(move |o| screen(o, left));
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    let keep = std::env::args().any(|a| a == "--keep");
    let left = signal(5u32);
    let times = signal(0u32);
    // Counting down while locked; unlocked at the end of it.
    spawn_local(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            if session_lock() == SessionLock::Locked {
                left.update(|l| *l = l.saturating_sub(1));
                if left.get_untracked() == 0 {
                    unlock_session();
                }
            }
        }
    })
    .detach();
    effect(move || {
        let now = session_lock();
        println!("the lock: {now:?}");
        if now != SessionLock::Off {
            return;
        }
        times.update(|t| *t += 1);
        match untrack(move || times.get()) {
            // When the app has started.
            1 => {
                spawn_local(async move { lock(left) }).detach();
            }
            n if keep && n <= 3 => {
                spawn_local(async move {
                    sleep(Duration::from_secs(2)).await;
                    lock(left);
                })
                .detach();
            }
            _ => quit(),
        }
    });
    let app = App::new();
    if keep { app.lasting() } else { app }.run()
}
