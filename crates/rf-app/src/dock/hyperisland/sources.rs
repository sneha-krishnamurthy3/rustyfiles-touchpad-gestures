//! Where HyperIsland's phase-1 alerts come from: the output volume (`sysstatus::audio`), the laptop panel's brightness and the user's
//! volume and media keys (`sysstatus::hyperwatch`). Every callback runs on a thread of its own and only sends a line to the Dock's
//! thread; a source that never answers simply shows nothing.
//!
//! A change of the volume shows only when the user caused it ([`user_caused`]): a volume or media key, or a turn of the wheel over the
//! right island's volume symbol ([`note_user_change`]), at most [`USER_WINDOW_MS`] before. A program's own change (a game, a call
//! ducking the music) shows nothing. The control centre's sliders do not count: the open panel shows the value already (as on the
//! iPhone, where the Control Center's slider brings no volume pop-up). A volume key beside another shell shows nothing here because
//! that shell already shows its own volume bar (issue 2698).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::StreamExt as _;
use gpui_kit::*;
use rf_win::dock::hyperisland::Activity;
use rf_win::sysstatus::bluetooth::Device;
use rf_win::sysstatus::power::BatterySnapshot;
use rf_win::shellhost::appcmd::{Shell, shell_now};
use rf_win::sysstatus::media::{self, Artwork, MediaSession, Transport};
use rf_win::sysstatus::{Subscription, audio, bluetooth, hyperwatch, power};

use super::Event;

/// How long after a key (or our own control) a change of the volume still counts as the user's.
pub const USER_WINDOW_MS: u64 = 600;

/// Whether a change at `now_ms` is the user's, the last key (or our own control) having been at `last_key_ms`. Pure.
pub fn user_caused(last_key_ms: Option<u64>, now_ms: u64) -> bool {
    last_key_ms.is_some_and(|k| now_ms >= k && now_ms - k <= USER_WINDOW_MS)
}

fn clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// What the user last did that can change the volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserChange {
    /// A volume or media key went down.
    Key,
    /// The wheel turned over the right island volume symbol.
    Dock,
}

/// When the user last pressed a volume or media key (+1 so that 0 means never).
static LAST_KEY: AtomicU64 = AtomicU64::new(0);

/// When the user last changed the volume from the Dock (+1 so that 0 means never).
static LAST_DOCK: AtomicU64 = AtomicU64::new(0);

/// The user changed the volume from the Dock: the change that follows is theirs.
pub fn note_user_change() {
    LAST_DOCK.store(clock_ms() + 1, Ordering::Relaxed);
}

fn note_key() {
    LAST_KEY.store(clock_ms() + 1, Ordering::Relaxed);
}

fn stored_time(value: u64) -> Option<u64> {
    match value {
        0 => None,
        t => Some(t - 1),
    }
}

fn last_key() -> Option<u64> {
    stored_time(LAST_KEY.load(Ordering::Relaxed))
}

fn last_change(now_ms: u64) -> Option<UserChange> {
    let key = last_key().filter(|t| user_caused(Some(*t), now_ms));
    let dock = stored_time(LAST_DOCK.load(Ordering::Relaxed)).filter(|t| user_caused(Some(*t), now_ms));
    match (key, dock) {
        (Some(k), Some(d)) if d >= k => Some(UserChange::Dock),
        (Some(_), _) => Some(UserChange::Key),
        (None, Some(_)) => Some(UserChange::Dock),
        (None, None) => None,
    }
}

/// Whether HyperIsland should show this volume change. Pure.
pub fn volume_alert(change: Option<UserChange>, shell: Shell) -> bool {
    match change {
        Some(UserChange::Dock) => true,
        Some(UserChange::Key) => shell == Shell::Nobody,
        None => false,
    }
}

/// Whether a brightness reading is news: not the first one (the state when the watch starts) and not the value it already had. Pure.
pub fn brightness_changed(before: Option<u32>, now: u32) -> bool {
    before.is_some_and(|b| b != now)
}

/// Whether HyperIsland shows a change of the panel's brightness, `shell` owning the shell window now. Explorer (or another shell)
/// shows its own brightness bar for the brightness keys, and both stood on top of each other (issue 4535), as the volume did before
/// issue 2698. Without one nobody else shows it. A change from Windows' Settings slider shows nothing beside a shell either: the
/// slider shows the value already. Pure.
pub fn brightness_alert(shell: Shell) -> bool {
    shell == Shell::Nobody
}

/// What a music session's change is news of: a new track (title or artist changed) always; pause or play only when the user pressed
/// a media key a moment before (a program pausing by itself, a call starting, is not shown). The first reading is not news. Pure.
pub fn music_alert(before: Option<&(String, String, bool)>, now: &MediaSession, user_key: bool) -> Option<Activity> {
    let b = before?;
    if now.title.is_empty() {
        return None;
    }
    let new_track = b.0 != now.title || b.1 != now.artist;
    let toggled = b.2 != now.playing && user_key;
    (new_track || toggled).then(|| Activity::Music { title: now.title.clone(), artist: now.artist.clone(), app: now.app.clone(), playing: now.playing })
}

/// The low battery levels announced once each while the battery runs down (design, "My calls").
pub const LOW_AT: [u8; 2] = [20, 10];

/// The audio devices (headsets, speakers) that are connected in `now` and were not in `before`: each is announced once. Pure.
pub fn headset_connected(before: &[Device], now: &[Device]) -> Vec<Device> {
    let same = |a: &Device, b: &Device| match (&a.address, &b.address) {
        (Some(x), Some(y)) => x == y,
        _ => a.name == b.name,
    };
    now.iter().filter(|d| d.connected && d.audio && !before.iter().any(|b| b.connected && same(b, d))).cloned().collect()
}

/// What changed in the battery: the charger plugged in or pulled out, or the level running down past one of [`LOW_AT`] while on the
/// battery. `None` for the first reading (the state at the start is not news) and on a machine without a battery. Pure.
pub fn power_alert(before: Option<BatterySnapshot>, now: BatterySnapshot) -> Option<Activity> {
    let b = before?;
    if !now.present || !b.present {
        return None;
    }
    if b.on_ac != now.on_ac {
        return Some(Activity::Power { plugged: now.on_ac, percent: now.percent, low: false });
    }
    let (Some(was), Some(is)) = (b.percent, now.percent) else { return None };
    (!now.on_ac && LOW_AT.iter().any(|&at| was > at && is <= at)).then_some(Activity::Power { plugged: false, percent: Some(is), low: true })
}

/// The cover of the track playing now, with the track's title: the island shows it in place of the music symbol when a music
/// activity has that title (不死's request on Discord, 2026-12-14). Windows hands the cover with the song; the media thread has it
/// decoded and cut down already.
static COVER: std::sync::Mutex<Option<(String, std::sync::Arc<Artwork>)>> = std::sync::Mutex::new(None);

/// The cover of the track titled `title`, when it is the one playing and it has one.
pub fn cover_for(title: &str) -> Option<std::sync::Arc<Artwork>> {
    COVER.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(t, _)| t == title).map(|(_, a)| a.clone())
}

/// Keeps `now`'s cover; true when it is another one than before (by its number), or came or went.
fn keep_cover(now: &MediaSession) -> bool {
    let new = now.artwork.clone().map(|a| (now.title.clone(), a));
    let mut c = COVER.lock().unwrap_or_else(|e| e.into_inner());
    let key = |x: &Option<(String, std::sync::Arc<Artwork>)>| x.as_ref().map(|(t, a)| (t.clone(), a.id));
    let changed = key(&c) != key(&new);
    *c = new;
    changed
}

/// The subscriptions; dropping them stops every source.
pub struct Sources {
    _audio: Subscription,
    _watch: Subscription,
    _power: Subscription,
    _bluetooth: Subscription,
    media: media::Media,
    _pump: Task<()>,
}

impl Sources {
    /// Previous, play / pause or next, from the expanded music form.
    pub fn transport(&self, t: Transport) {
        self.media.transport(t);
    }
}

/// News from the Dock's islands (the keyboard language, a safe eject); nothing happens while HyperIsland is off.
pub fn push(a: Activity, cx: &mut App) {
    super::apply(Event::Push(a), cx);
}

/// Starts the sources; their news reaches `super::apply` on the Dock's thread.
pub fn start(cx: &mut App) -> Sources {
    let (tx, mut rx) = unbounded::<Event>();
    let audio_tx: UnboundedSender<Event> = tx.clone();
    // (the first reading is the state at the start, not a change: it is only remembered)
    let last = std::sync::Mutex::new(None::<(f32, bool)>);
    let audio_sub = audio::subscribe(move |snap| {
        if !snap.available {
            return;
        }
        let now = (snap.volume, snap.muted);
        let mut prev = last.lock().unwrap_or_else(|e| e.into_inner());
        let changed = prev.is_some_and(|p| p != now);
        *prev = Some(now);
        let change = last_change(clock_ms());
        if changed && change.is_some_and(|c| volume_alert(Some(c), shell_now())) {
            let _ = audio_tx.unbounded_send(Event::Push(Activity::Volume { level: snap.volume, muted: snap.muted }));
        }
    });
    let power_tx = tx.clone();
    let last_power = std::sync::Mutex::new(None::<BatterySnapshot>);
    let power_sub = power::subscribe(move |now| {
        let mut prev = last_power.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = power_alert(*prev, now) {
            let _ = power_tx.unbounded_send(Event::Push(a));
        }
        *prev = Some(now);
    });
    let bt_tx = tx.clone();
    let last_devices = std::sync::Mutex::new(None::<Vec<Device>>);
    // (issue 3184: this one runs with nothing open, so it is not read every few seconds like the panel's)
    let bt_sub = bluetooth::subscribe_paced(bluetooth::Pace::Background, move |snap| {
        let mut prev = last_devices.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(before) = prev.as_ref() {
            for d in headset_connected(before, &snap.devices) {
                let _ = bt_tx.unbounded_send(Event::Push(Activity::Headset { name: d.name, battery: d.battery }));
            }
        }
        *prev = Some(snap.devices.clone());
    });
    let media_tx = tx.clone();
    let last_track = std::sync::Mutex::new(None::<(String, String, bool)>);
    let media_watch = media::subscribe(move |snap| {
        let Some(now) = snap.session.as_ref() else { return };
        // (the cover first: a new track's activity finds it when it is drawn; a cover that comes later draws the island again)
        if keep_cover(now) {
            let _ = media_tx.unbounded_send(Event::Cover);
        }
        let mut prev = last_track.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = music_alert(prev.as_ref(), now, user_caused(last_key(), clock_ms())) {
            let _ = media_tx.unbounded_send(Event::Push(a));
        }
        *prev = Some((now.title.clone(), now.artist.clone(), now.playing));
    });
    let watch_tx = tx;
    // (Windows sends the panel's brightness once when the watch registers, and again with the same value at times: only a real change
    // is news)
    let last_brightness = std::sync::Mutex::new(None::<u32>);
    let watch = hyperwatch::start(move |signal| match signal {
        hyperwatch::Signal::UserKey => note_key(),
        hyperwatch::Signal::PanelBrightness(v) => {
            let mut prev = last_brightness.lock().unwrap_or_else(|e| e.into_inner());
            if brightness_changed(*prev, v) && brightness_alert(shell_now()) {
                let _ = watch_tx.unbounded_send(Event::Push(Activity::Brightness { level: v as f32 / 100.0 }));
            }
            *prev = Some(v);
        }
    });
    let pump = cx.spawn(async move |cx| {
        // (it ends when the sources are dropped: their senders go with them)
        while let Some(event) = rx.next().await {
            cx.update(|cx| super::apply(event, cx));
        }
    });
    Sources { _audio: audio_sub, _watch: watch, _power: power_sub, _bluetooth: bt_sub, media: media_watch, _pump: pump }
}

#[cfg(test)]
mod tests {
    use super::{UserChange, brightness_alert, brightness_changed, headset_connected, music_alert, power_alert, user_caused, volume_alert};
    use rf_win::shellhost::appcmd::Shell;
    use rf_win::sysstatus::media::MediaSession;

    fn track(title: &str, artist: &str, playing: bool) -> MediaSession {
        MediaSession { app: "Spotify".into(), title: title.into(), artist: artist.into(), playing, can_previous: true, can_next: true, can_toggle: true, artwork: None }
    }

    #[test]
    fn a_new_track_is_news_and_a_pause_only_after_a_key() {
        let was = ("Song".to_string(), "Band".to_string(), true);
        assert!(matches!(music_alert(Some(&was), &track("Next", "Band", true), false), Some(Activity::Music { .. })), "a new track");
        assert_eq!(music_alert(Some(&was), &track("Song", "Band", false), false), None, "paused by the program itself");
        assert!(music_alert(Some(&was), &track("Song", "Band", false), true).is_some(), "paused with the media key");
        assert_eq!(music_alert(None, &track("Song", "Band", true), true), None, "the first reading");
        assert_eq!(music_alert(Some(&was), &track("", "", true), true), None, "nothing playing");
    }

    #[test]
    fn only_a_real_brightness_change_is_news() {
        assert!(!brightness_changed(None, 70), "the reading at the start");
        assert!(!brightness_changed(Some(70), 70), "the same value again");
        assert!(brightness_changed(Some(70), 60));
        // issue 4535: beside Explorer (or another shell) its own brightness bar shows, ours would stand on it
        assert!(brightness_alert(Shell::Nobody));
        assert!(!brightness_alert(Shell::Explorer));
        assert!(!brightness_alert(Shell::Foreign));
    }
    use rf_win::dock::hyperisland::Activity;
    use rf_win::sysstatus::bluetooth::Device;
    use rf_win::sysstatus::power::from_status;

    fn dev(name: &str, connected: bool, audio: bool) -> Device {
        Device { name: name.into(), connected, audio, address: Some(format!("{:0>12}", name.len())), ..Default::default() }
    }

    #[test]
    fn a_headset_that_connects_is_announced_once() {
        let mouse = dev("Mouse", true, false);
        let before = vec![mouse.clone(), dev("Buds Pro", false, true)];
        let now = vec![mouse.clone(), dev("Buds Pro", true, true)];
        assert_eq!(headset_connected(&before, &now).iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Buds Pro"]);
        assert!(headset_connected(&now, &now).is_empty(), "the same list again: nothing");
        assert!(headset_connected(&[], &[dev("Mouse", true, false)]).is_empty(), "not a sound device");
    }

    #[test]
    fn the_charger_and_low_battery_are_announced_once_each() {
        // (ac_line 1 = plugged; battery_flag 0 = on battery, 8 = charging)
        let on_battery = |p: u8| from_status(0, 0, p, 0, 3600);
        let plugged = |p: u8| from_status(1, 8, p, 0, u32::MAX);
        assert_eq!(power_alert(Some(on_battery(40)), plugged(40)), Some(Activity::Power { plugged: true, percent: Some(40), low: false }));
        assert_eq!(power_alert(Some(plugged(40)), on_battery(40)), Some(Activity::Power { plugged: false, percent: Some(40), low: false }));
        assert_eq!(power_alert(Some(on_battery(21)), on_battery(20)), Some(Activity::Power { plugged: false, percent: Some(20), low: true }));
        assert_eq!(power_alert(Some(on_battery(20)), on_battery(19)), None);
        assert_eq!(power_alert(Some(on_battery(11)), on_battery(10)), Some(Activity::Power { plugged: false, percent: Some(10), low: true }));
    }

    #[test]
    fn the_first_reading_announces_nothing() {
        assert_eq!(power_alert(None, from_status(1, 8, 50, 0, u32::MAX)), None);
        assert_eq!(power_alert(Some(from_status(0, 128, 0, 0, 0)), from_status(1, 128, 0, 0, 0)), None, "no battery");
    }

    #[test]
    fn a_volume_key_beside_another_shell_shows_only_that_shell_bar() {
        assert!(!volume_alert(Some(UserChange::Key), Shell::Explorer));
        assert!(!volume_alert(Some(UserChange::Key), Shell::Foreign));
        assert!(volume_alert(Some(UserChange::Key), Shell::Nobody));
        assert!(volume_alert(Some(UserChange::Dock), Shell::Explorer));
        assert!(!volume_alert(None, Shell::Nobody));
    }

    #[test]
    fn only_changes_right_after_a_key_or_our_control_count() {
        assert!(user_caused(Some(1000), 1500));
        assert!(user_caused(Some(1000), 1600));
        assert!(!user_caused(Some(1000), 1700));
        assert!(!user_caused(None, 5000), "a program's own change shows nothing");
    }
}
