//! Windows release hygiene: embed VERSIONINFO + an application manifest into the exe.
//!
//! Every field comes from Cargo.toml (`CARGO_PKG_*`), so a renamed project (tools/new-app.py)
//! inherits correct metadata without touching this file. No-op unless the *target* is Windows,
//! so Linux builds and tests never need a resource compiler. Under `cargo xwin` on Linux,
//! winresource runs the system `llvm-rc` (override with `RC_PATH`); on a Windows host it finds
//! `rc.exe` from the Windows SDK.
use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=RC_PATH");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let name = env::var("CARGO_PKG_NAME").unwrap();
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let description = env::var("CARGO_PKG_DESCRIPTION").unwrap_or_default();
    // "Jane Doe <jane@x>:Other" -> "Jane Doe, Other" (no e-mail addresses in the exe).
    let authors = env::var("CARGO_PKG_AUTHORS")
        .unwrap_or_default()
        .split(':')
        .map(|a| a.split('<').next().unwrap_or("").trim().to_string())
        .filter(|a| !a.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let license = env::var("CARGO_PKG_LICENSE").unwrap_or_default();
    // The bin target has the package's name (kept that way by tools/new-app.py).
    let exe = format!("{name}.exe");

    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", &name)
        .set(
            "FileDescription",
            if description.is_empty() {
                &name
            } else {
                &description
            },
        )
        .set("ProductVersion", &version)
        .set("FileVersion", &version)
        .set("InternalName", &name)
        .set("OriginalFilename", &exe)
        .set_manifest(MANIFEST);
    if !authors.is_empty() {
        res.set("CompanyName", &authors);
        let copyright = if license.is_empty() {
            format!("Copyright (c) {authors}")
        } else {
            format!("Copyright (c) {authors}. License: {license}")
        };
        res.set("LegalCopyright", &copyright);
    }
    // Only the shipped binary gets the resources (not test or example exes).
    if let Err(e) = res.compile_for(&name) {
        panic!("embedding VERSIONINFO/manifest failed (is llvm-rc on PATH? set RC_PATH): {e}");
    }
}

/// asInvoker (never elevates), Windows 10/11 compatibility GUID, long paths and
/// per-monitor-v2 DPI awareness. winit also requests PerMonitorV2 at runtime
/// (SetProcessDpiAwarenessContext); with the manifest already declaring it that call is a
/// harmless no-op, and the awareness is in place before any window or DLL code runs.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 and Windows 11 -->
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <!-- Package identity from the sparse package in package/content/AppxManifest.xml
       (Identity Name, Publisher and Application Id must match exactly). Without that package
       registered, Windows ignores this element and the exe runs without identity. -->
  <msix xmlns="urn:schemas-microsoft-com:msix.v1" publisher="CN=Shima Dev (rauldev-yoru)"
        packageName="Shima.Identity" applicationId="Shima"/>
</assembly>
"#;
