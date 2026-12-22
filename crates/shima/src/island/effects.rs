//! What a click does outside the island, and what it reads from Windows: opening a validated
//! URL/URI with the shell, the clipboard, starting shima-settings, the user's notification state,
//! high contrast and reduced motion. The shell, the clipboard and process starts run on
//! short-lived threads: the UI thread never waits for a browser, a URI handler, an app holding
//! the clipboard or the antivirus. What fails comes back to the UI thread as a [`Failure`].

use crate::host::spawn_win::CREATE_PROCESS;
use crate::strings;
use shima_core::alerts::Presence;
use shima_core::theme::{Rgba, Theme};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor, SYS_COLOR_INDEX};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::{CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Shell::{QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, SHQueryUserNotificationState, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DestroyWindow, HWND_MESSAGE, PostMessageW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SPI_GETMOUSEHOVERTIME,
    SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
};
use windows::core::{PCWSTR, PWSTR, w};

const CF_UNICODETEXT: u32 = 13;
/// Posted to the island when a [`Failure`] is queued.
pub const WM_APP_EFFECT: u32 = WM_APP + 3;
/// Another app may hold the clipboard open for a moment (a clipboard manager reading it).
const CLIPBOARD_TRIES: u32 = 5;
const CLIPBOARD_RETRY: Duration = Duration::from_millis(20);

/// A click's effect that failed: the plugin it was for and what to tell the user.
pub struct Failure {
    pub plugin: String,
    pub title: String,
}

/// Where the effect threads report failures: queued for the UI thread, woken by
/// [`WM_APP_EFFECT`].
#[derive(Clone)]
pub struct Report {
    hwnd: isize,
    failures: Arc<Mutex<Vec<Failure>>>,
}

impl Report {
    pub fn new(hwnd: HWND) -> Self {
        Report { hwnd: hwnd.0 as isize, failures: Arc::default() }
    }

    fn fail(&self, plugin: &str, title: String) {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner).push(Failure { plugin: plugin.into(), title });
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_APP_EFFECT, WPARAM(0), LPARAM(0));
        }
    }

    pub fn take(&self) -> Vec<Failure> {
        std::mem::take(&mut *self.failures.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// [`CREATE_PROCESS`] for a process started from a click; a wait behind a plugin spawn that the
/// antivirus holds is logged (`what`: the scheme or host, never a whole link).
fn creating_process(what: &str) -> MutexGuard<'static, ()> {
    let t = Instant::now();
    let g = CREATE_PROCESS.lock().unwrap_or_else(PoisonError::into_inner);
    let waited = t.elapsed();
    if waited >= Duration::from_millis(100) {
        super::log(&format!("{what}: waited {} ms for a plugin start to finish creating its process", waited.as_millis()));
    }
    g
}

/// What the log and the user may see of a link: an https URL's host, else the URI's scheme (the
/// rest may carry a token).
fn shown_part(target: &str) -> &str {
    match target.strip_prefix("https://") {
        Some(rest) => rest.split(['/', '?', '#']).next().unwrap_or(""),
        None => target.split_once(':').map_or("", |(s, _)| s),
    }
}

/// `scheme` is a URL protocol a handler registered (`HKCR\<scheme>` with a `URL Protocol`
/// value): without it the shell launches nothing for a URI, or treats it as something else.
pub fn registered(scheme: &str) -> bool {
    let key: Vec<u16> = scheme.encode_utf16().chain(Some(0)).collect();
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, PCWSTR(key.as_ptr()), w!("URL Protocol"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

/// Open `target` (an https URL or a URI of a declared, registered scheme, both validated just
/// before) with its default handler, for `plugin`. ShellExecute gets it as one argument: the
/// validation refused quotes, spaces and the characters that would split it.
pub fn open(target: String, plugin: String, report: Report) {
    let _ = std::thread::Builder::new().name("shima-open".into()).spawn(move || {
        let what = shown_part(&target).to_owned();
        let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
        let _creating = creating_process(&what);
        let code = unsafe {
            // ShellExecute may use COM (URI handlers): its own apartment, on its own thread.
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
            let r = ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL);
            if com {
                CoUninitialize();
            }
            r.0 as isize
        };
        // ShellExecute's own convention: 32 or less is an error code.
        if code <= 32 {
            super::log(&format!("open {what} for {plugin} failed: ShellExecute returned {code}"));
            report.fail(&plugin, strings::open_failed(strings::lang(), &what));
        }
    });
}

/// One clipboard format with `bytes` (the clipboard owns the memory once it is set).
unsafe fn put(format: u32, bytes: &[u8]) -> windows::core::Result<()> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return Err(windows::core::Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(mem);
        SetClipboardData(format, Some(HANDLE(mem.0))).inspect_err(|_| {
            let _ = GlobalFree(Some(mem));
        })?;
        Ok(())
    }
}

/// Fill the open clipboard: `text`, and for a `sensitive` one the formats that keep it out of
/// clipboard history, cloud sync and clipboard monitors.
unsafe fn fill(text: &str, sensitive: bool) -> windows::core::Result<()> {
    let wide: Vec<u8> = text.encode_utf16().chain(Some(0)).flat_map(u16::to_ne_bytes).collect();
    unsafe {
        EmptyClipboard()?;
        put(CF_UNICODETEXT, &wide)?;
        if sensitive {
            let no = 0u32.to_ne_bytes();
            put(RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")), &no)?;
            put(RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")), &no)?;
            put(RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")), &no)?;
        }
    }
    Ok(())
}

/// Put `text` on the clipboard for `plugin` (a `copy` action, at most 4 KiB, validated) from a
/// thread with its own message-only window as the clipboard owner: EmptyClipboard sends the
/// previous owner WM_DESTROYCLIPBOARD and waits for it, and a hung owner must not freeze the
/// island.
pub fn copy(text: String, sensitive: bool, plugin: String, report: Report) {
    let _ = std::thread::Builder::new().name("shima-clipboard".into()).spawn(move || {
        let done = unsafe {
            let owner = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None);
            owner.and_then(|hwnd| {
                let mut opened = OpenClipboard(Some(hwnd));
                for _ in 1..CLIPBOARD_TRIES {
                    if opened.is_ok() {
                        break;
                    }
                    std::thread::sleep(CLIPBOARD_RETRY);
                    opened = OpenClipboard(Some(hwnd));
                }
                let done = opened.and_then(|()| {
                    let r = fill(&text, sensitive);
                    let _ = CloseClipboard();
                    r
                });
                let _ = DestroyWindow(hwnd);
                done
            })
        };
        if let Err(e) = done {
            super::log(&format!("copy for {plugin} failed: {e}"));
            report.fail(&plugin, strings::copy_failed(strings::lang()));
        }
    });
}

/// Start shima-settings (next to this exe), on plugin `open` when given; it keeps itself to one
/// window and hands `open` to one already running. Inherits no handle (a plugin's pipe end
/// would stay open in it), and starts suspended so the foreground right this click earned is
/// passed on before its first instruction can ask for it; a pipe-driven click has none to pass.
pub fn launch_settings(open: Option<String>) {
    let _ = std::thread::Builder::new().name("shima-settings-start".into()).spawn(move || {
        let Ok(exe) = std::env::current_exe().map(|p| p.with_file_name("shima-settings.exe")) else { return };
        let open = open.filter(|id| shima_core::manifest::id_ok(id)).map(|id| format!(" --open {id}")).unwrap_or_default();
        let app: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(exe.as_os_str()).chain(Some(0)).collect();
        let mut cmd: Vec<u16> = format!("\"{}\"{open}", exe.display()).encode_utf16().chain(Some(0)).collect();
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let _creating = creating_process("shima-settings");
        let created =
            unsafe { CreateProcessW(PCWSTR(app.as_ptr()), Some(PWSTR(cmd.as_mut_ptr())), None, None, false, CREATE_SUSPENDED, None, PCWSTR::null(), &si, &mut pi) };
        if let Err(e) = created {
            super::log(&format!("shima-settings did not start: {e}"));
            return;
        }
        unsafe {
            let _ = AllowSetForegroundWindow(pi.dwProcessId);
            ResumeThread(pi.hThread);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
    });
}

/// How long the pointer must rest on the island before it opens (Settings > mouse hover time;
/// 400 ms by default).
pub fn hover_time_ms() -> u32 {
    let mut ms = 400u32;
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETMOUSEHOVERTIME, 0, Some(&mut ms as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    ms
}

/// Windows' notification state, for the banner: Focus / quiet time, presentation mode, nobody
/// there (locked, screen saver). Its "busy" and "Direct3D full screen" are session-wide (a video
/// full screen on the other monitor would silence the island): full screen is judged per
/// monitor instead (`super::fullscreen`), and the island is hidden then.
pub fn presence() -> Presence {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(QUNS_QUIET_TIME) => Presence::QuietTime,
        Ok(QUNS_PRESENTATION_MODE | QUNS_NOT_PRESENT) => Presence::Busy,
        _ => Presence::Free,
    }
}

fn sys(i: SYS_COLOR_INDEX) -> Rgba {
    let c = unsafe { GetSysColor(i) };
    Rgba { r: (c & 0xFF) as f32 / 255.0, g: ((c >> 8) & 0xFF) as f32 / 255.0, b: ((c >> 16) & 0xFF) as f32 / 255.0, a: 1.0 }
}

/// The island's theme (dark, or the system's high-contrast colours) and whether the user turned
/// animations off (Settings > Accessibility > Visual effects).
pub fn system_look() -> (Theme, bool) {
    let mut hc = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let mut animate = windows::core::BOOL(1);
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, Some(&mut hc as *mut _ as *mut _), none);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut animate as *mut _ as *mut _), none);
    }
    let theme =
        if hc.dwFlags.contains(HCF_HIGHCONTRASTON) { Theme::high_contrast(sys(COLOR_WINDOW), sys(COLOR_WINDOWTEXT), sys(COLOR_HIGHLIGHT)) } else { Theme::dark() };
    (theme, !animate.as_bool())
}
