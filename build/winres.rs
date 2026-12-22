// Shared by the exe crates' build.rs (`include!`): embed VERSIONINFO + an application manifest.
//
// Every field comes from the crate's Cargo.toml (`CARGO_PKG_*`). No-op unless the *target* is
// Windows, so Linux builds and tests never need a resource compiler. Under `cargo xwin` on Linux,
// winresource runs the system `llvm-rc` (override with `RC_PATH`).

/// `extra` is inserted inside `<assembly>` (e.g. the `<msix>` identity element); `icons` are
/// (resource id, .ico path relative to the crate), the lowest id first (Explorer's exe icon).
fn embed_windows_resources(extra: &str, icons: &[(&str, &str)]) {
    use std::env;
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=../../build/winres.rs");
    println!("cargo:rerun-if-env-changed=RC_PATH");
    for (_, path) in icons {
        println!("cargo:rerun-if-changed={path}");
    }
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
    let exe = format!("{name}.exe");
    let manifest = MANIFEST.replace("<!--EXTRA-->", extra);

    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", "shima")
        .set("FileDescription", if description.is_empty() { &name } else { &description })
        .set("ProductVersion", &version)
        .set("FileVersion", &version)
        .set("InternalName", &name)
        .set("OriginalFilename", &exe)
        .set_manifest(&manifest);
    let dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    for (id, path) in icons {
        res.set_icon_with_id(&format!("{dir}/{path}"), id);
    }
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

/// asInvoker (never elevates), Windows 10/11 compatibility GUID, long paths and per-monitor-v2
/// DPI awareness, declared before any window or DLL code runs.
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
<!--EXTRA-->
</assembly>
"#;
