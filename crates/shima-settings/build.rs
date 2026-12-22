include!("../../build/winres.rs");

fn main() {
    embed_windows_resources("", &[("1", "../shima/assets/shima.ico")]);
}
