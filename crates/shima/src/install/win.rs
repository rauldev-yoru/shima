//! Windows side of `--install` / `--uninstall` ([`super`] has the layout): stop the running
//! island, copy, register, relaunch; and the `Run` value the tray menu toggles.
//!
//! Output goes to stdout when there is one (a terminal that redirects it, a test harness); started
//! from Explorer or Settings > Installed apps there is none, so the report and the one question
//! become message boxes.
//!
//! `--install` refuses to run elevated: the island it starts, and every plugin that island
//! starts, would run as administrator until the next sign-in (`CreateProcessW` gives the child the
//! caller's token).

use super::{
    Cli, FILES, RUN_VALUE, Roots, System, TOKEN_BYTES, UNINSTALLING_VALUE, aside_name, canon, is_leftover, keep_for_installed, publisher, run_command, run_target,
    same_path, token_ok, uninstall_copy, uninstall_copy_pid,
};
use crate::strings::{self, Install as T, lang};
use shima_store::island::request_checked;
use shima_store::winio::{elevated, known_folder, random_hex};
use std::io::{BufRead, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_SHARING_VIOLATION, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
use windows::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW};
use windows::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, STARTF_USESHOWWINDOW,
    STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW, SW_SHOWNOACTIVATE};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};

/// How long a running island gets to quit (its plugins' shutdown included).
const QUIT_WAIT: Duration = Duration::from_secs(10);
/// How long the relaunched island may take to answer: the antivirus holds a new exe ~12 s.
const READY_WAIT: Duration = Duration::from_secs(15);
/// How long a removal retries a file something still holds (the old process ending).
const REMOVE_RETRY: Duration = Duration::from_secs(5);
/// How long moving a fresh copy into place retries a sharing violation: the antivirus scans the
/// `.new` it was just written to for a moment.
const SWAP_RETRY: Duration = Duration::from_secs(3);

/// The install this process works on: a test one from the environment, else the user's.
pub fn roots() -> Result<Roots, String> {
    let var = |k| std::env::var_os(k).filter(|v| !v.is_empty());
    Roots::select(var(super::ROOT_ENV).map(PathBuf::from), var(super::REG_ENV).map(|v| v.to_string_lossy().into_owned()), || {
        Some(System { user_programs: known_folder(&FOLDERID_UserProgramFiles)?, start_programs: known_folder(&FOLDERID_Programs)?, temp: std::env::temp_dir() })
    })
}

fn w(s: &str) -> HSTRING {
    HSTRING::from(s)
}

fn reg_sz(key: &str, name: &str) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut cb = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &w(key), &w(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&raw mut cb)) };
    r.ok().ok()?;
    Some(String::from_utf16_lossy(&buf[..(cb as usize / 2).saturating_sub(1)]))
}

fn set_sz(key: &str, name: &str, value: &str) -> Result<(), String> {
    let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &w(key), &w(name), REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) }
        .ok()
        .map_err(|e| format!("HKCU\\{key}\\{name}: {e}"))
}

fn set_dword(key: &str, name: &str, value: u32) -> Result<(), String> {
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &w(key), &w(name), REG_DWORD.0, Some((&raw const value).cast()), 4) }
        .ok()
        .map_err(|e| format!("HKCU\\{key}\\{name}: {e}"))
}

/// A missing key or value already is what a removal wants.
fn gone(e: WIN32_ERROR) -> windows::core::Result<()> {
    if e == ERROR_FILE_NOT_FOUND { Ok(()) } else { e.ok() }
}

/// The `Run` value exists (the tray menu's check mark). Whether Windows' Startup page turned it
/// off is Windows' own record, never read here.
pub fn autostart(r: &Roots) -> bool {
    reg_sz(&r.run_key, RUN_VALUE).is_some()
}

/// Write the `Run` value for `exe`, or remove it (`None`). Only on an explicit user action
/// (install, the tray menu), never to "repair" it at start.
pub fn set_autostart(r: &Roots, exe: Option<&Path>) -> Result<(), String> {
    match exe {
        Some(exe) => set_sz(&r.run_key, RUN_VALUE, &run_command(exe)?),
        None => gone(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &w(&r.run_key), &w(RUN_VALUE)) }).map_err(|e| e.to_string()),
    }
}

/// Files an update left in `dir`: removed by the island at start (its own folder only). A copy
/// still running stays until the start after it ends.
pub fn remove_leftovers(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if e.file_name().to_str().is_some_and(is_leftover) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Process `pid` still runs. One that can't be opened for another reason than not existing
/// counts as running: nothing of it is removed.
fn running(pid: u32) -> bool {
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let r = WaitForSingleObject(h, 0);
                let _ = CloseHandle(h);
                r == WAIT_TIMEOUT
            }
            Err(e) => e.code() != ERROR_INVALID_PARAMETER.to_hresult(),
        }
    }
}

/// Uninstall copies in `temp` whose process ended (each removes the install folder and exits;
/// nothing deletes the copy itself): at `--install` and at every island start. Only files named
/// like one, and only when their pid no longer runs (a reused pid keeps the file a while longer).
pub fn remove_stale_uninstall_copies(temp: &Path) {
    let Ok(rd) = std::fs::read_dir(temp) else { return };
    for e in rd.flatten() {
        if e.file_name().to_str().and_then(uninstall_copy_pid).is_some_and(|pid| !running(pid)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Where the text goes: stdout when this process has one, else message boxes.
struct Out {
    console: bool,
    text: String,
}

impl Out {
    fn new() -> Out {
        let console = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok_and(|h| !h.is_invalid() && !h.0.is_null());
        Out { console, text: String::new() }
    }

    fn say(&mut self, line: &str) {
        if self.console {
            println!("{line}");
        } else {
            self.text.push_str(line);
            self.text.push('\n');
        }
    }

    fn t(&mut self, t: T) {
        self.say(&strings::install(lang(), t));
    }

    /// One yes/no question; `yes` = `--yes` answered it. No stdin to read = no.
    fn ask(&mut self, q: &str, yes: bool) -> bool {
        if yes {
            self.t(T::AnsweredYes { q });
            return true;
        }
        if self.console {
            print!("{q} {} ", strings::install(lang(), T::YesNo));
            let _ = std::io::stdout().flush();
            let mut a = String::new();
            let _ = std::io::stdin().lock().read_line(&mut a);
            return matches!(a.trim().to_lowercase().as_str(), "s" | "si" | "sí" | "y" | "yes");
        }
        unsafe { MessageBoxW(None, &w(q), &w("Shima"), MB_YESNO | MB_ICONQUESTION) == IDYES }
    }

    fn finish(self, ok: bool) {
        if !self.console && !self.text.is_empty() {
            let style = if ok { MB_OK | MB_ICONINFORMATION } else { MB_OK | MB_ICONWARNING };
            unsafe { MessageBoxW(None, &w(self.text.trim_end()), &w("Shima"), style) };
        }
    }
}

/// A command-line mistake in an install command (exit code 2), shown like its report: started
/// from a shortcut there is no console to print it on.
pub fn usage_error(e: &str) -> i32 {
    let mut out = Out::new();
    out.say(e);
    out.finish(false);
    2
}

/// The island serving the control pipe: its pid (as Windows reports the pipe's server, not as
/// the server says) and the exe it runs, links resolved.
fn running_island() -> Option<(u32, Option<PathBuf>)> {
    let (pid, _) = request_checked("ping", |_| true).ok()??;
    Some((pid, shima_store::winio::image_path(pid).map(|p| canon(&p))))
}

/// Wait for process `pid` to end (`true` if it did, or was already gone).
fn wait_exit(pid: u32, timeout: Duration) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true };
        let r = WaitForSingleObject(h, timeout.as_millis() as u32);
        let _ = CloseHandle(h);
        r == WAIT_OBJECT_0
    }
}

/// Quit the island `pid` through its pipe; terminate it only if the user says so.
fn stop(pid: u32, out: &mut Out, yes: bool) -> Result<(), String> {
    let t = Instant::now();
    // Only to that island: another process may have the name by now.
    let _ = request_checked("quit", |p| p == pid);
    if wait_exit(pid, QUIT_WAIT) {
        out.t(T::Closed { pid, ms: t.elapsed().as_millis() });
        return Ok(());
    }
    if !out.ask(&strings::install(lang(), T::AskTerminate { pid, secs: QUIT_WAIT.as_secs() }), yes) {
        return Err(strings::install(lang(), T::Cancelled));
    }
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).map_err(|e| e.to_string())?;
        let _ = TerminateProcess(h, 1);
        let _ = WaitForSingleObject(h, 5_000);
        let _ = CloseHandle(h);
    }
    out.t(T::Terminated { pid });
    Ok(())
}

fn move_file(from: &Path, to: &Path) -> windows::core::Result<()> {
    unsafe { MoveFileExW(&HSTRING::from(from.as_os_str()), &HSTRING::from(to.as_os_str()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }
}

/// Copy `src` to `dir\name` as `name.new`, then swap it in. A running exe can't be replaced but
/// can be renamed: it is moved aside (`name.old`, removed by the next start) and the copy takes
/// its name. Whatever fails, `dir\name` is left as it was (the previous version under its name).
fn place(src: &Path, dir: &Path, name: &str, out: &mut Out) -> Result<(), String> {
    let (new, dst) = (dir.join(format!("{name}.new")), dir.join(name));
    std::fs::copy(src, &new).map_err(|e| format!("{name}: {e}"))?;
    let sharing = |e: &windows::core::Error| e.code() == ERROR_SHARING_VIOLATION.to_hresult();
    let swap = || {
        let t = Instant::now();
        loop {
            match move_file(&new, &dst) {
                Err(e) if sharing(&e) && t.elapsed() < SWAP_RETRY => std::thread::sleep(Duration::from_millis(200)),
                r => return r,
            }
        }
    };
    let fail = |msg: String| {
        let _ = std::fs::remove_file(&new);
        msg
    };
    let Err(e) = swap() else { return Ok(()) };
    if e.code() != ERROR_ACCESS_DENIED.to_hresult() && !sharing(&e) {
        return Err(fail(format!("{name}: {e}")));
    }
    let aside = aside_name(name, |n| {
        let p = dir.join(n);
        p.exists() && std::fs::remove_file(&p).is_err()
    })
    .ok_or_else(|| fail(strings::install_no_aside_name(lang(), name)))?;
    let aside_path = dir.join(&aside);
    move_file(&dst, &aside_path).map_err(|e| fail(strings::install_aside_failed(lang(), name, &e.to_string())))?;
    if let Err(e) = swap() {
        // The previous version goes back under its name: `Run` and the shortcut keep a program.
        return Err(fail(match move_file(&aside_path, &dst) {
            Ok(()) => format!("{name}: {e}"),
            Err(_) => strings::install(lang(), T::NotRestored { name, e: &e.to_string(), aside: &aside }),
        }));
    }
    out.t(T::MovedAside { name, aside: &aside });
    Ok(())
}

/// The Start-menu shortcut to `exe` (no AppUserModelID: Shima's identity comes from its package).
fn shortcut(lnk: &Path, exe: &Path) -> Result<(), String> {
    let e = |e: windows::core::Error| format!("{}: {e}", lnk.display());
    if let Some(dir) = lnk.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(e)?;
        let exe_w = HSTRING::from(exe.as_os_str());
        link.SetPath(&exe_w).map_err(e)?;
        link.SetIconLocation(&exe_w, 0).map_err(e)?;
        if let Some(dir) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(e)?;
        }
        link.SetDescription(&w("Shima")).map_err(e)?;
        link.cast::<IPersistFile>().map_err(e)?.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(e)
    }
}

/// Settings > Apps > Installed apps (per user): uninstalling there runs `--uninstall`.
fn uninstall_entry(r: &Roots) -> Result<(), String> {
    let exe = r.exe().display().to_string();
    let k = &r.uninstall_key;
    let kb: u64 = FILES.iter().filter_map(|f| std::fs::metadata(r.programs.join(f)).ok()).map(|m| m.len()).sum::<u64>() / 1024;
    set_sz(k, "DisplayName", "Shima")?;
    set_sz(k, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    set_sz(k, "Publisher", &publisher(env!("CARGO_PKG_AUTHORS")))?;
    set_sz(k, "InstallLocation", &r.programs.display().to_string())?;
    // `path,index` unquoted, the form the shell's `PathParseIconLocationW` splits at the last
    // comma (a quoted path parses the same there; unquoted is what most entries hold).
    set_sz(k, "DisplayIcon", &format!("{exe},0"))?;
    set_sz(k, "UninstallString", &format!("\"{exe}\" --uninstall"))?;
    set_sz(k, "QuietUninstallString", &format!("\"{exe}\" --uninstall --yes"))?;
    set_dword(k, "EstimatedSize", kb.min(u32::MAX as u64) as u32)?;
    set_dword(k, "NoModify", 1)?;
    set_dword(k, "NoRepair", 1)?;
    // A token an interrupted uninstall left: no copy may finish against this install any more.
    gone(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &w(k), &w(UNINSTALLING_VALUE)) }).map_err(|e| e.to_string())
}

/// This process's environment without the switches an installed island must not inherit
/// (`--install` run from a dev terminal), sorted the way `CreateProcessW` expects the block.
fn installed_environment() -> Vec<u16> {
    let mut vars: Vec<_> = std::env::vars_os().filter(|(k, _)| k.to_str().is_none_or(keep_for_installed)).collect();
    vars.sort_by_cached_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(k.encode_wide());
        block.push(u16::from(b'='));
        block.extend(v.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

/// Start the island `exe` without taking the foreground; returns its pid. `clean`: with
/// [`installed_environment`] (a real install), else this process's own (a test install's
/// island must see the same throwaway roots).
fn launch(exe: &Path, clean: bool) -> Result<u32, String> {
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut cmd: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain(Some(0)).collect();
    let dir = exe.parent().map(|d| HSTRING::from(d.as_os_str())).unwrap_or_default();
    let env = clean.then(installed_environment);
    let flags = if env.is_some() { CREATE_UNICODE_ENVIRONMENT } else { PROCESS_CREATION_FLAGS(0) };
    let si =
        STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_USESHOWWINDOW, wShowWindow: SW_SHOWNOACTIVATE.0 as u16, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(PCWSTR(app.as_ptr()), Some(PWSTR(cmd.as_mut_ptr())), None, None, false, flags, env.as_ref().map(|e| e.as_ptr().cast()), &dir, &si, &mut pi)
            .map_err(|e| e.to_string())?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(pi.dwProcessId)
}

/// Wait until island `pid` answers its pipe; the ms it took.
fn wait_ready(pid: u32) -> Option<u128> {
    let t = Instant::now();
    while t.elapsed() < READY_WAIT {
        if running_island().is_some_and(|(p, _)| p == pid) {
            return Some(t.elapsed().as_millis());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn data_note(out: &mut Out) {
    let s = shima_store::Store::from_env();
    out.t(T::DataKept { local: &s.local.display().to_string(), roaming: &s.roaming.display().to_string() });
}

fn this_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map(|p| canon(&p)).map_err(|e| e.to_string())
}

fn install(yes: bool, out: &mut Out) -> Result<(), String> {
    if elevated() {
        return Err(strings::install(lang(), T::Elevated));
    }
    let r = roots()?;
    let me = this_exe()?;
    let src = me.parent().ok_or_else(|| strings::install_no_folder(lang()))?.to_path_buf();
    remove_stale_uninstall_copies(&r.temp);
    let target = r.exe();
    out.t(T::Installing { version: env!("CARGO_PKG_VERSION"), dir: &r.programs.display().to_string(), test: !r.is_real() });
    if let Some(f) = FILES.iter().find(|f| !src.join(f).is_file()) {
        return Err(strings::install(lang(), T::Missing { file: f }));
    }
    // Only a Shima of this install (or of the folder installing it) is stopped; another one
    // (a dev build) is left alone, and then the new one can't start beside it.
    let (mut other, mut stopped) = (None, None);
    if let Some((pid, image)) = running_island() {
        match image {
            Some(img) if same_path(&img, &canon(&target)) || same_path(&img, &me) => {
                stop(pid, out, yes)?;
                stopped = Some(img);
            }
            img => other = Some((pid, img)),
        }
    }
    if let Err(e) = put_in_place(&r, &src, out) {
        // A failed update must not leave the user without the island it closed.
        if let Some(img) = stopped.filter(|p| p.is_file())
            && let Ok(pid) = launch(&img, r.is_real())
        {
            out.t(T::Reopened { pid });
        }
        return Err(e);
    }
    match other {
        Some((pid, img)) => out.t(T::OtherRuns { pid, image: &img.map_or_else(|| "?".into(), |p| p.display().to_string()) }),
        None => {
            let pid = launch(&target, r.is_real())?;
            match wait_ready(pid) {
                Some(ms) => out.t(T::Opened { pid, ms }),
                None => out.t(T::OpenedSilent { pid, secs: READY_WAIT.as_secs() }),
            }
        }
    }
    data_note(out);
    Ok(())
}

/// The files and registrations of an install from `src`.
fn put_in_place(r: &Roots, src: &Path, out: &mut Out) -> Result<(), String> {
    let target = r.exe();
    std::fs::create_dir_all(&r.programs).map_err(|e| format!("{}: {e}", r.programs.display()))?;
    if same_path(src, &canon(&r.programs)) {
        out.t(T::AlreadyInPlace);
    } else {
        for f in FILES {
            place(&src.join(f), &r.programs, f, out)?;
        }
        out.t(T::Copied { files: &FILES.join(", ") });
    }
    // A first install starts with Windows; an update keeps what the user chose since.
    let update = reg_sz(&r.uninstall_key, "DisplayName").is_some();
    if !update || autostart(r) {
        set_autostart(r, Some(&target))?;
        out.t(T::RunSet { key: &format!("{}\\{RUN_VALUE}", r.run_key) });
    } else {
        out.t(T::RunKeptOff);
    }
    shortcut(&r.shortcut, &target)?;
    out.t(T::Shortcut { path: &r.shortcut.display().to_string() });
    uninstall_entry(r)?;
    out.t(T::Entry { key: &r.uninstall_key });
    Ok(())
}

fn uninstall(yes: bool, out: &mut Out) -> Result<(), String> {
    let r = roots()?;
    out.t(T::Uninstalling { dir: &r.programs.display().to_string(), test: !r.is_real() });
    if let Some((pid, Some(img))) = running_island()
        && same_path(&img, &canon(&r.exe()))
    {
        stop(pid, out, yes)?;
    }
    let me = this_exe()?;
    if me.parent().is_some_and(|d| same_path(d, &canon(&r.programs))) {
        // A running exe can't delete itself: a copy in the temp folder finishes once this ends,
        // and only a copy holding the token this uninstall leaves in the entry.
        let token = random_hex(TOKEN_BYTES).map_err(|e| e.to_string())?;
        set_sz(&r.uninstall_key, UNINSTALLING_VALUE, &token)?;
        std::fs::create_dir_all(&r.temp).map_err(|e| e.to_string())?;
        let tmp = r.temp.join(uninstall_copy(std::process::id()));
        std::fs::copy(&me, &tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::process::Command::new(&tmp)
            .arg("--uninstall-finish")
            .arg(&r.programs)
            .arg(std::process::id().to_string())
            .arg(&token)
            // A process's current folder can't be removed: not the one being emptied.
            .current_dir(&r.temp)
            .spawn()
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        out.t(T::CopyFinishes { path: &tmp.display().to_string() });
        // Without a console the report would be a message box keeping this exe open (and
        // undeletable) until clicked: the copy reports instead.
        out.text.clear();
        return Ok(());
    }
    remove_files(&r.programs, out)?;
    unregister(&r, out)?;
    data_note(out);
    Ok(())
}

/// The registrations, once the files are gone: a file still open keeps the install listed in
/// Installed apps, where the user can try again.
fn unregister(r: &Roots, out: &mut Out) -> Result<(), String> {
    // Ours only when it starts this install.
    match reg_sz(&r.run_key, RUN_VALUE) {
        Some(cmd) if run_target(&cmd).is_some_and(|p| same_path(&p, &r.exe())) => {
            set_autostart(r, None)?;
            out.t(T::RunRemoved);
        }
        Some(_) => out.t(T::RunOther),
        None => {}
    }
    if r.shortcut.exists() {
        std::fs::remove_file(&r.shortcut).map_err(|e| format!("{}: {e}", r.shortcut.display()))?;
        out.t(T::ShortcutRemoved);
    }
    gone(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &w(&r.uninstall_key)) }).map_err(|e| e.to_string())?;
    out.t(T::EntryRemoved);
    Ok(())
}

/// Remove Shima's files from the install folder `dir`, then the folder if nothing else is left.
fn remove_files(dir: &Path, out: &mut Out) -> Result<(), String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        out.t(T::FolderGone);
        return Ok(());
    };
    let ours: Vec<PathBuf> = rd.flatten().filter(|e| e.file_name().to_str().is_some_and(|n| FILES.contains(&n) || is_leftover(n))).map(|e| e.path()).collect();
    let t = Instant::now();
    let mut left: Vec<&PathBuf> = ours.iter().collect();
    while !left.is_empty() {
        left.retain(|p| std::fs::remove_file(p).is_err() && p.exists());
        if left.is_empty() || t.elapsed() > REMOVE_RETRY {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if !left.is_empty() {
        let names: Vec<_> = left.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy()).collect();
        return Err(strings::install(lang(), T::NotRemoved { names: &names.join(", ") }));
    }
    match std::fs::remove_dir(dir) {
        Ok(()) => out.t(T::FilesAndFolder { n: ours.len() }),
        Err(_) => out.t(T::FilesOnly { n: ours.len() }),
    }
    Ok(())
}

/// The temporary copy's part of an uninstall: only the install folder, only for the uninstall
/// that left `token` in the entry, once that uninstall has ended.
fn finish(dir: &Path, after: u32, token: &str, out: &mut Out) -> Result<(), String> {
    let r = roots()?;
    if !same_path(&canon(dir), &canon(&r.programs)) {
        return Err(strings::install(lang(), T::NotInstallFolder { dir: &dir.display().to_string() }));
    }
    if !token_ok(reg_sz(&r.uninstall_key, UNINSTALLING_VALUE).as_deref(), token) {
        return Err(strings::install(lang(), T::BadToken));
    }
    wait_exit(after, QUIT_WAIT);
    remove_files(&r.programs, out)?;
    unregister(&r, out)?;
    out.t(T::Uninstalled);
    data_note(out);
    Ok(())
}

/// Run one install command; the process exit code.
pub fn run(cli: Cli) -> i32 {
    let mut out = Out::new();
    let r = match &cli {
        Cli::Install { yes } => install(*yes, &mut out),
        Cli::Uninstall { yes } => uninstall(*yes, &mut out),
        Cli::Finish { dir, after, token } => finish(dir, *after, token, &mut out),
    };
    if let Err(e) = &r {
        out.say(&format!("ERROR {e}"));
    }
    out.finish(r.is_ok());
    if r.is_ok() { 0 } else { 1 }
}
