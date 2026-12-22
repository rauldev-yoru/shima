//! `shima-smtc-fixture.exe`: a SILENT media session for Shima's tests on a real PC (dev only,
//! never shipped). It plays nothing: a hidden window (never shown, never focused) gets Windows'
//! media transport controls (`ISystemMediaTransportControlsInterop::GetForWindow`, as browsers
//! do) and publishes obviously fake metadata, a generated thumbnail, a timeline and a state, all
//! scripted line by line on stdin:
//!
//! `track <n>` (title "Shima Test <n>", artist "Fixture", album "Shima"),
//! `meta <title>|<artist>|<album>` (any metadata until the next `track`), `art on|off|<file>`
//! (a thumbnail generated per track, none, or a picture file's bytes as they are, e.g. to measure
//! the island's decode of a large one), `play`, `pause`, `stop`, `changing`,
//! `timeline <position s> <duration s>`, `rate <r>`, `buttons <prev 0|1> <next 0|1>`,
//! `transition <n> <gap ms>` (a player's track change: Changing, track `n` at 0 s, then Playing
//! after the gap, timed here rather than by the script's pipe), `quit`.
//!
//! stdout: `READY pid=<pid> aumid=<id>`, then `OK <command>` / `ERR <command> <error>` per line
//! and `BUTTON <name>` for every transport button Windows sends it (the presses a test expects).
//! It changes nothing on its own when a button is pressed: the script decides the state.

#[cfg(not(windows))]
fn main() {
    eprintln!("shima-smtc-fixture publishes a Windows media session: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(windows)]
mod win {
    use std::io::{BufRead, Write};
    use std::sync::mpsc;
    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Media::*;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, Interface, Result, w};
    use windows_future::IAsyncOperation;

    pub const AUMID: &str = "Shima.SmtcFixture";
    const WM_APP_LINE: u32 = WM_APP + 1;

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    fn say(line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    /// A 320x180 24-bit BMP (16:9 like a video thumbnail), so the island's square crop shows; each
    /// track gets its own green, since the island won't take the last track's picture for a new one.
    fn thumbnail_bmp(track: &str) -> Vec<u8> {
        let green = track.bytes().fold(0x40u8, |g, c| g.wrapping_mul(31).wrapping_add(c));
        let (w, h) = (320u32, 180u32);
        let size = 54 + w * h * 3;
        let mut b = Vec::with_capacity(size as usize);
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&w.to_le_bytes());
        b.extend_from_slice(&h.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for y in 0..h {
            for x in 0..w {
                let ring = ((x as i32 - 160).pow(2) + (y as i32 - 90).pow(2)) < 60 * 60;
                let (r, g, bl) = if ring { (0xF2, 0xC1, 0x4E) } else { ((x * 255 / w) as u8, green, (y * 255 / h) as u8) };
                b.extend_from_slice(&[bl, g, r]);
            }
        }
        b
    }

    fn reference(bytes: &[u8]) -> Result<RandomAccessStreamReference> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(bytes)?;
        writer.StoreAsync()?.cast::<IAsyncOperation<u32>>()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        RandomAccessStreamReference::CreateFromStream(&stream)
    }

    fn secs(s: &str) -> Option<TimeSpan> {
        s.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(|v| TimeSpan { Duration: (v * 10_000_000.0) as i64 })
    }

    /// The thumbnail: none, the generated one of the current track, or a file's bytes.
    enum Art {
        Off,
        Generated,
        File(Vec<u8>),
    }

    fn timeline(smtc: &SystemMediaTransportControls, p: TimeSpan, d: TimeSpan) -> Result<()> {
        let tl = SystemMediaTransportControlsTimelineProperties::new()?;
        tl.SetStartTime(TimeSpan { Duration: 0 })?;
        tl.SetMinSeekTime(TimeSpan { Duration: 0 })?;
        tl.SetEndTime(d)?;
        tl.SetMaxSeekTime(d)?;
        tl.SetPosition(p)?;
        smtc.UpdateTimelineProperties(&tl)
    }

    /// Title, artist and album set with `meta` (instead of the generated `track` ones).
    type Meta = Option<[String; 3]>;

    fn display(smtc: &SystemMediaTransportControls, art: &Art, track: &str, meta: &Meta) -> Result<()> {
        let d = smtc.DisplayUpdater()?;
        d.SetType(MediaPlaybackType::Music)?;
        let m = d.MusicProperties()?;
        let [title, artist, album] = meta.clone().unwrap_or_else(|| [format!("Shima Test {track}"), "Fixture".into(), "Shima".into()]);
        m.SetTitle(&HSTRING::from(title))?;
        m.SetArtist(&HSTRING::from(artist))?;
        m.SetAlbumTitle(&HSTRING::from(album))?;
        match art {
            Art::Off => d.SetThumbnail(None)?,
            Art::Generated => d.SetThumbnail(&reference(&thumbnail_bmp(track))?)?,
            Art::File(bytes) => d.SetThumbnail(&reference(bytes)?)?,
        }
        d.Update()
    }

    fn apply(smtc: &SystemMediaTransportControls, art: &mut Art, (track, meta): (&mut String, &mut Meta), d: &mut TimeSpan, line: &str) -> Result<()> {
        let mut it = line.split_whitespace();
        let bad = || windows::core::Error::from_hresult(windows::Win32::Foundation::E_INVALIDARG);
        if let Some(rest) = line.trim().strip_prefix("meta ") {
            let parts: Vec<String> = rest.split('|').map(|p| p.trim().to_owned()).collect();
            *meta = Some(<[String; 3]>::try_from(parts).map_err(|_| bad())?);
            return display(smtc, art, track, meta);
        }
        match (it.next(), it.next(), it.next()) {
            (Some("track"), Some(n), None) => {
                *track = n.to_owned();
                *meta = None;
            }
            (Some("art"), Some("on"), None) => *art = Art::Generated,
            (Some("art"), Some("off"), None) => *art = Art::Off,
            (Some("art"), Some(path), None) => *art = Art::File(std::fs::read(path).map_err(|_| bad())?),
            (Some("play"), None, None) => return smtc.SetPlaybackStatus(MediaPlaybackStatus::Playing),
            (Some("pause"), None, None) => return smtc.SetPlaybackStatus(MediaPlaybackStatus::Paused),
            (Some("stop"), None, None) => return smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped),
            (Some("changing"), None, None) => return smtc.SetPlaybackStatus(MediaPlaybackStatus::Changing),
            (Some("rate"), Some(r), None) => return smtc.SetPlaybackRate(r.parse().map_err(|_| bad())?),
            (Some("buttons"), Some(p), Some(n)) => {
                smtc.SetIsPreviousEnabled(p == "1")?;
                return smtc.SetIsNextEnabled(n == "1");
            }
            (Some("timeline"), Some(p), Some(dur)) => {
                *d = secs(dur).ok_or_else(bad)?;
                return timeline(smtc, secs(p).ok_or_else(bad)?, *d);
            }
            (Some("transition"), Some(n), Some(gap)) => {
                let gap: u64 = gap.parse().ok().filter(|g| *g <= 5_000).ok_or_else(bad)?;
                smtc.SetPlaybackStatus(MediaPlaybackStatus::Changing)?;
                *track = n.to_owned();
                *meta = None;
                display(smtc, art, track, meta)?;
                timeline(smtc, TimeSpan { Duration: 0 }, *d)?;
                std::thread::sleep(std::time::Duration::from_millis(gap));
                return smtc.SetPlaybackStatus(MediaPlaybackStatus::Playing);
            }
            _ => return Err(bad()),
        }
        display(smtc, art, track, meta)
    }

    pub fn run() -> i32 {
        match session() {
            Ok(code) => code,
            Err(e) => {
                say(&format!("ERR start {e}"));
                1
            }
        }
    }

    fn session() -> Result<i32> {
        unsafe {
            SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(AUMID))?;
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let class = w!("ShimaSmtcFixture");
            let instance = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance, lpszClassName: class, ..Default::default() });
            // Never shown: no WS_VISIBLE and no ShowWindow, so it can't take the focus.
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!("Shima SMTC fixture"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;
            let interop = windows::core::factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
            let smtc: SystemMediaTransportControls = interop.GetForWindow(hwnd)?;
            smtc.SetIsEnabled(true)?;
            smtc.SetIsPlayEnabled(true)?;
            smtc.SetIsPauseEnabled(true)?;
            smtc.SetIsNextEnabled(true)?;
            smtc.SetIsPreviousEnabled(true)?;
            smtc.ButtonPressed(&TypedEventHandler::new(|_, a: windows::core::Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                if let Some(a) = a.as_ref() {
                    let names = ["play", "pause", "stop", "record", "fastforward", "rewind", "next", "previous", "channelup", "channeldown"];
                    say(&format!("BUTTON {}", names.get(a.Button()?.0 as usize).unwrap_or(&"other")));
                }
                Ok(())
            }))?;
            let (tx, rx) = mpsc::channel::<String>();
            let hw = hwnd.0 as isize;
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    let Ok(line) = line else { break };
                    // PowerShell's redirected stdin starts with a UTF-8 BOM.
                    if tx.send(line.trim_start_matches('\u{feff}').to_owned()).is_err() {
                        break;
                    }
                    let _ = PostMessageW(Some(HWND(hw as *mut _)), WM_APP_LINE, WPARAM(0), LPARAM(0));
                }
                // stdin closed (the test is gone): quit too.
                let _ = tx.send("quit".into());
                let _ = PostMessageW(Some(HWND(hw as *mut _)), WM_APP_LINE, WPARAM(0), LPARAM(0));
            });
            say(&format!("READY pid={} aumid={AUMID}", std::process::id()));
            let (mut art, mut track, mut meta, mut duration) = (Art::Off, "1".to_owned(), None, TimeSpan { Duration: 0 });
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_APP_LINE {
                    for line in rx.try_iter() {
                        if line.trim() == "quit" {
                            say("OK quit");
                            let _ = smtc.SetIsEnabled(false);
                            let _ = DestroyWindow(hwnd);
                            return Ok(0);
                        }
                        match apply(&smtc, &mut art, (&mut track, &mut meta), &mut duration, &line) {
                            Ok(()) => say(&format!("OK {}", line.trim())),
                            Err(e) => say(&format!("ERR {} {:#010x}", line.trim(), e.code().0)),
                        }
                    }
                }
                DispatchMessageW(&msg);
            }
            Ok(0)
        }
    }
}
