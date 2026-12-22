//! rustyfiles ↔ DirectLook iletileri (tek örnek borusu üzerinden, satır başına bir ileti).

use std::path::PathBuf;

use super::ShowOpts;

/// DirectLook'un tek örnek adı (boru ve kilit).
pub const APP: &str = "directlook";

/// The single-instance name. `RUSTYFILES_LOOK_INSTANCE=<x>` gives a test copy its own
/// ("directlook-<x>"), so it never talks to the user's running DirectLook.
pub fn app_name() -> String {
    match std::env::var("RUSTYFILES_LOOK_INSTANCE") {
        Ok(x) if !x.is_empty() => format!("{APP}-{x}"),
        _ => APP.to_string(),
    }
}
/// `--parent <pid>`: the rustyfiles process that started DirectLook.
pub const PARENT_ARG: &str = "--parent";
const PREFIX: &str = "\u{1}dl:";
const TO_APP_PREFIX: &str = "\u{1}directlook:";
/// Between the two paths of [`Msg::Compare`].
const PAIR: char = '\u{1F}';

/// DirectLook'a giden ileti.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Göster (komut satırı `--look`).
    Show(PathBuf, ShowOpts),
    /// Açıksa kapat, değilse göster (rustyfiles'ta Boşluk).
    Toggle(PathBuf),
    /// Seçim değişti: açıksa bu dosyaya geç, değilse bir şey yapma.
    Follow(PathBuf),
    /// Two files side by side (Space on two selected files): left, right.
    Compare(PathBuf, PathBuf),
    Close,
    /// Ayar dosyası değişti.
    Reload,
    Quit,
    /// Yalnız çalışsın (arka planda başlatma).
    Wake,
    /// The icon in the notification area is to be looked at again (rustyfiles' own came or went; see `app::sync_tray`).
    TrayAgain,
    /// The rustyfiles that started DirectLook has ended (see `app::watch_parent`).
    ParentGone,
}

impl Msg {
    /// Messages that may open or raise a preview window in the DirectLook process and need Windows
    /// foreground permission when "Focus the window when it opens" is on (issue 4445).
    pub fn grants_foreground(&self) -> bool {
        matches!(self, Msg::Show(..) | Msg::Toggle(..) | Msg::Compare(..))
    }

    pub fn encode(&self) -> String {
        let opts = |o: &ShowOpts| [(o.topmost, "top"), (o.pin, "pin")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<Vec<_>>().join(",");
        match self {
            Msg::Show(p, o) => format!("{PREFIX}show|{}|{}", opts(o), p.display()),
            Msg::Toggle(p) => format!("{PREFIX}toggle|{}", p.display()),
            Msg::Follow(p) => format!("{PREFIX}follow|{}", p.display()),
            // (U+001F, which no Windows path holds, parts the two)
            Msg::Compare(a, b) => format!("{PREFIX}compare|{}{PAIR}{}", a.display(), b.display()),
            Msg::Close => format!("{PREFIX}close"),
            Msg::Reload => format!("{PREFIX}reload"),
            Msg::Quit => format!("{PREFIX}quit"),
            Msg::Wake => String::new(),
            Msg::TrayAgain => format!("{PREFIX}tray"),
            Msg::ParentGone => format!("{PREFIX}parent-gone"),
        }
    }

    pub fn decode(s: &str) -> Option<Msg> {
        if s.trim().is_empty() {
            return Some(Msg::Wake);
        }
        let rest = s.strip_prefix(PREFIX)?;
        let (verb, arg) = rest.split_once('|').unwrap_or((rest, ""));
        Some(match verb {
            "show" => {
                let (opts, path) = arg.split_once('|')?;
                let mut o = ShowOpts::default();
                for w in opts.split(',') {
                    match w {
                        "top" => o.topmost = true,
                        "pin" => o.pin = true,
                        _ => {}
                    }
                }
                Msg::Show(PathBuf::from(path), o)
            }
            "toggle" => Msg::Toggle(PathBuf::from(arg)),
            "follow" => Msg::Follow(PathBuf::from(arg)),
            "compare" => {
                let (a, b) = arg.split_once(PAIR)?;
                Msg::Compare(PathBuf::from(a), PathBuf::from(b))
            }
            "close" => Msg::Close,
            "reload" => Msg::Reload,
            "quit" => Msg::Quit,
            "tray" => Msg::TrayAgain,
            "parent-gone" => Msg::ParentGone,
            _ => return None,
        })
    }
}

/// DirectLook'tan rustyfiles'a giden ileti.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToApp {
    /// Önizleme penceresi kapandı (rustyfiles "açık" bilgisini bırakır).
    LookClosed,
    /// Ayarlar → DirectLook sayfasını aç.
    OpenSettings,
    /// An arrow key in DirectLook: the list's selection moves to the next (true) or the previous item, and DirectLook shows that.
    Step(bool),
}

impl ToApp {
    pub fn encode(&self) -> String {
        match self {
            ToApp::LookClosed => format!("{TO_APP_PREFIX}closed"),
            ToApp::OpenSettings => format!("{TO_APP_PREFIX}settings"),
            ToApp::Step(true) => format!("{TO_APP_PREFIX}next"),
            ToApp::Step(false) => format!("{TO_APP_PREFIX}prev"),
        }
    }

    pub fn decode(s: &str) -> Option<ToApp> {
        match s.strip_prefix(TO_APP_PREFIX)? {
            "closed" => Some(ToApp::LookClosed),
            "settings" => Some(ToApp::OpenSettings),
            "next" => Some(ToApp::Step(true)),
            "prev" => Some(ToApp::Step(false)),
            _ => None,
        }
    }
}

/// The program DirectLook runs in: rustyfiles itself, with `--directlook` first (`app::DISPATCH_ARG`). Started directly, not through
/// rf-launcher's directlook.exe stub, so a preview waits for no extra process. (On Linux the program is plain "rustyfiles", issue 2.)
pub fn exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let p = me.with_file_name(format!("rustyfiles{}", std::env::consts::EXE_SUFFIX));
    Some(if p.exists() { p } else { me })
}

/// What the "Start with Windows" entry of DirectLook starts: rf-launcher's directlook.exe stub next to the program when it is
/// there (Task Manager's startup list then says "DirectLook", not a second "rustyfiles", and older entries already point at it),
/// else the program itself with `--directlook` (Linux, a build without the stub).
pub fn start_with_windows_command() -> Option<(PathBuf, Vec<&'static str>)> {
    let me = std::env::current_exe().ok()?;
    let stub = me.with_file_name(format!("directlook{}", std::env::consts::EXE_SUFFIX));
    if cfg!(windows) && stub.exists() {
        return Some((stub, vec!["--background"]));
    }
    Some((exe()?, vec![super::app::DISPATCH_ARG, "--background"]))
}

/// İletiyi DirectLook'a gönderir; çalışmıyorsa (ve `start` ise) onu bu iletiyle başlatır.
/// Hiç beklemez: arka planda yapılır.
pub fn send(msg: Msg, start: bool) {
    if msg.grants_foreground() {
        // Grant foreground permission synchronously while rustyfiles still holds the foreground
        // lock so DirectLook can activate its window after a previous auto-close (issue 4445).
        rf_win::look::win::allow_any_foreground();
    }
    std::thread::spawn(move || {
        let text = msg.encode();
        if rf_win::single_instance::send_to(&app_name(), &text) {
            return;
        }
        if !start {
            return;
        }
        let Some(exe) = exe() else {
            log::warn!("DirectLook: the program could not be found");
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(super::app::DISPATCH_ARG);
        if text.is_empty() {
            cmd.arg("--background");
        } else {
            cmd.args(["--msg", &text]);
        }
        // (DirectLook leaves with this process when nothing else needs it, a crash included: see `app::watch_parent`)
        cmd.args([PARENT_ARG, &std::process::id().to_string()]);
        if let Err(e) = cmd.spawn() {
            log::warn!("directlook başlatılamadı: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Msg, ToApp};
    use crate::look::ShowOpts;

    #[test]
    fn messages_round_trip() {
        let p = PathBuf::from(r"C:\a b\ş|x.mp4");
        for m in [
            Msg::Show(p.clone(), ShowOpts { topmost: true, pin: false }),
            Msg::Toggle(p.clone()),
            Msg::Follow(p.clone()),
            Msg::Compare(p.clone(), PathBuf::from(r"D:\yedek\ş|x.mp4")),
            Msg::Close,
            Msg::Reload,
            Msg::Quit,
            Msg::Wake,
            Msg::TrayAgain,
            Msg::ParentGone,
        ] {
            assert_eq!(Msg::decode(&m.encode()), Some(m.clone()), "{m:?}");
        }
        assert_eq!(Msg::decode(r"C:\klasör"), None);
        // a pair without its second path is no message
        assert_eq!(Msg::decode("\u{1}dl:compare|C:\\a.txt"), None);
        assert_eq!(Msg::decode(""), Some(Msg::Wake));
    }

    #[test]
    fn messages_to_rustyfiles() {
        for m in [ToApp::LookClosed, ToApp::OpenSettings, ToApp::Step(true), ToApp::Step(false)] {
            assert_eq!(ToApp::decode(&m.encode()), Some(m));
        }
        assert_eq!(ToApp::decode(r"C:\Windows"), None);
    }

    #[test]
    fn only_open_messages_grant_foreground() {
        let p = PathBuf::from(r"C:\a.jpg");
        assert!(Msg::Show(p.clone(), ShowOpts::default()).grants_foreground());
        assert!(Msg::Toggle(p.clone()).grants_foreground());
        assert!(Msg::Compare(p.clone(), p.clone()).grants_foreground());
        for m in [Msg::Follow(p), Msg::Close, Msg::Reload, Msg::Quit, Msg::Wake, Msg::TrayAgain, Msg::ParentGone] {
            assert!(!m.grants_foreground(), "{m:?} must not grant foreground");
        }
    }
}
