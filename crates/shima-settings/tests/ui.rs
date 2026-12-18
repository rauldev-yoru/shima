//! Headless UI tests: drive widgets by accessible label (AccessKit), assert state, snapshot PNGs.
//!
//! Snapshots live in `tests/snapshots/`. Update with `UPDATE_SNAPSHOTS=1 cargo test`.
//! Adapter: egui_kittest prefers a CPU adapter (lavapipe/llvmpipe) for reproducible pixels;
//! set `WNL_KITTEST_GPU=1` to render on the first discrete/integrated GPU instead (see README).

use eframe::{egui_wgpu, wgpu};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, HarnessBuilder};
use shima_settings::egui::accesskit::Toggled;
use shima_settings::{AppState, SystemInfo, WnlApp, egui, labels};

const SIZE: egui::Vec2 = egui::vec2(420.0, 300.0);

fn builder() -> HarnessBuilder<WnlApp> {
    // No mouse cursor in snapshots: keeps them about the UI, not about where the last click was.
    let b = Harness::builder()
        .with_size(SIZE)
        .with_pixels_per_point(1.0)
        .with_render_cursor(false);
    if std::env::var_os("WNL_KITTEST_GPU").is_some() {
        b.wgpu_setup(gpu_setup())
    } else {
        b.wgpu()
    }
}

/// Prefer a real GPU (discrete > integrated) over llvmpipe.
fn gpu_setup() -> egui_wgpu::WgpuSetup {
    use std::sync::Arc;
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.native_adapter_selector = Some(Arc::new(|adapters, _surface| {
        let mut v: Vec<_> = adapters.iter().collect();
        v.sort_by_key(|a| match a.get_info().device_type {
            wgpu::DeviceType::DiscreteGpu => 0,
            wgpu::DeviceType::IntegratedGpu => 1,
            wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
            wgpu::DeviceType::Cpu => 3,
        });
        let a = v.first().map(|a| (*a).clone()).ok_or("no adapter")?;
        eprintln!("kittest adapter: {:?}", a.get_info());
        Ok(a)
    }));
    egui_wgpu::WgpuSetup::CreateNew(setup)
}

/// Runs the real `eframe::App` (same code path as the Windows exe), with fixed system info.
fn harness() -> Harness<'static, WnlApp> {
    builder().build_eframe(|_cc| WnlApp::new(AppState::new(SystemInfo::fixed())))
}

#[test]
fn initial_render() {
    let mut h = harness();
    h.run();
    h.get_by_label(labels::INCREMENT);
    h.get_by_label(labels::GREET);
    h.get_by_label("Count: 0");
    h.snapshot("initial_dark");
}

#[test]
fn counter_buttons() {
    let mut h = harness();
    for _ in 0..3 {
        h.get_by_label(labels::INCREMENT).click();
        h.run();
    }
    h.get_by_label(labels::DECREMENT).click();
    h.run();
    assert_eq!(h.state().state.count, 2);
    h.get_by_label("Count: 2");
}

#[test]
fn greet_flow() {
    let mut h = harness();
    let field = h.get_by_label(labels::NAME_FIELD);
    field.focus();
    field.type_text("Raul");
    h.run();
    assert_eq!(h.state().state.name, "Raul");
    h.get_by_label(labels::GREET).click();
    h.run();
    assert_eq!(h.state().state.greeting.as_deref(), Some("Hello, Raul!"));
    h.get_by_label("Hello, Raul!");
    h.snapshot("greeted_dark");
}

#[test]
fn theme_toggle() {
    let mut h = harness();
    h.run();
    let cb = h.get_by_label(labels::DARK_MODE);
    assert_eq!(cb.accesskit_node().toggled(), Some(Toggled::True));
    cb.click();
    h.run();
    assert!(!h.state().state.dark_mode);
    assert_eq!(h.ctx.theme(), egui::Theme::Light);
    assert_eq!(
        h.get_by_label(labels::DARK_MODE).accesskit_node().toggled(),
        Some(Toggled::False)
    );
    h.snapshot("light");
}
/// Same steps the Windows UIA check does (invoke "+", set "Name", invoke "Greet", toggle
/// "Dark mode"), with the system info the reference test PC reports, so `parity_light.png` can be
/// diffed pixel-by-pixel against the client area of the Windows `capture_window` (see REPORT.md).
/// Values are that PC's (24 logical CPUs, 3 monitors reported by SM_CMONITORS).
#[test]
fn windows_parity() {
    let system = SystemInfo {
        os: "Windows (Win32)".to_owned(),
        logical_cpus: 24,
        monitors: Some(3),
    };
    let mut h = builder().build_eframe(|_cc| WnlApp::new(AppState::new(system)));
    h.run();
    // What `./dev.sh pc-show parity_initial_dark` compares against right after launch.
    h.snapshot("parity_initial_dark");
    h.get_by_label(labels::INCREMENT).click_accesskit(); // like UIA Invoke: no pointer, no hover
    h.run();
    h.get_by_label(labels::NAME_FIELD)
        .set_text_value_accesskit("Raul");
    h.run();
    h.get_by_label(labels::GREET).click_accesskit();
    h.run();
    h.get_by_label(labels::DARK_MODE).click_accesskit(); // like UIA Toggle
    h.run();
    assert_eq!(h.state().state.name, "Raul");
    h.get_by_label("Count: 1");
    h.get_by_label("Hello, Raul!");
    h.snapshot("parity_light");
}
