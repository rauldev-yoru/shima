//! `plugin://<path>` image sources: PNG/JPEG files in the plugin's own folder. The UI thread never
//! touches the disk for them: a file is read once per run on a loader thread, and once it is in the
//! view's `plugin://` sources become the `data:` bytes the painter already draws (decoded there by
//! Windows' own codec, like any plugin image). Until then, and when the file can't be used, the
//! source stays `plugin://` and the painter draws the generic placeholder.

use shima_core::validate::{MAX_IMAGE_BYTES, image_data_src, plugin_file};
use shima_core::view::{Kind, Node, View};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Distinct files one run may ask for (each is one bounded read); the rest are refused.
pub const MAX_FILES_PER_RUN: usize = 32;

/// What a loader thread hands back: `plugin://` source -> its `data:` source, or why not.
pub type Loaded = Vec<(String, Result<Arc<str>, String>)>;

/// `rel` inside `dir`, both canonical: `..`, drive or stream names (`:`), and links or junctions
/// that lead out of the folder are refused.
pub fn resolve(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let segments_ok = rel.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
    if !segments_ok || rel.starts_with('/') || rel.contains([':', '\\']) || rel.chars().any(char::is_control) {
        return Err("not a relative path inside the plugin folder".into());
    }
    let root = dir.canonicalize().map_err(|e| format!("plugin folder: {e}"))?;
    let file = root.join(rel).canonicalize().map_err(|e| e.to_string())?;
    if !file.starts_with(&root) {
        return Err("leads out of the plugin folder".into());
    }
    Ok(file)
}

/// The `data:` source of `plugin://<rel>` in `dir` (at most [`MAX_IMAGE_BYTES`] read).
pub fn load(dir: &Path, rel: &str) -> Result<Arc<str>, String> {
    let path = resolve(dir, rel)?;
    let f = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(format!("not a file of at most {} KiB", MAX_IMAGE_BYTES / 1024));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    f.take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    image_data_src(&bytes).map(Arc::from).ok_or_else(|| "not a PNG or JPEG within the size and pixel caps".into())
}

/// Read every source in `srcs` from `dir` (on a loader thread).
pub fn load_all(dir: &Path, srcs: Vec<String>) -> Loaded {
    srcs.into_iter().map(|src| (src.clone(), plugin_file(&src).ok_or_else(|| "bad plugin:// path".to_owned()).and_then(|rel| load(dir, rel)))).collect()
}

#[derive(Clone, Debug, PartialEq)]
enum File {
    Loading,
    Ready(Arc<str>),
    Failed,
}

/// One run's `plugin://` files.
#[derive(Debug, Default)]
pub struct Images {
    files: HashMap<String, File>,
}

impl Images {
    /// Swap the `plugin://` sources of `view` whose file is loaded for their bytes. Returns the
    /// sources seen for the first time, now loading; with `can_load` false (a built-in: no folder)
    /// or past [`MAX_FILES_PER_RUN`] they fail at once instead.
    pub fn apply(&mut self, view: &mut View, can_load: bool) -> Vec<String> {
        let (files, mut new) = (&mut self.files, Vec::new());
        for_each_src(view, &mut |src| {
            if !src.starts_with("plugin://") {
                return;
            }
            if let Some(f) = files.get(src.as_str()) {
                if let File::Ready(data) = f {
                    *src = data.to_string();
                }
                return;
            }
            let load = can_load && files.len() < MAX_FILES_PER_RUN;
            files.insert(src.clone(), if load { File::Loading } else { File::Failed });
            if load {
                new.push(src.clone());
            }
        });
        new
    }

    /// A loader's results; returns the failures (source, why) for the plugin's log.
    pub fn loaded(&mut self, files: Loaded) -> Vec<(String, String)> {
        let mut failed = Vec::new();
        for (src, r) in files {
            let f = match r {
                Ok(data) => File::Ready(data),
                Err(why) => {
                    failed.push((src.clone(), why));
                    File::Failed
                }
            };
            self.files.insert(src, f);
        }
        failed
    }
}

/// Every image source of the view: `image` nodes and `now_playing` art, pill and pages.
fn for_each_src(view: &mut View, f: &mut impl FnMut(&mut String)) {
    fn node(n: &mut Node, f: &mut impl FnMut(&mut String)) {
        match &mut n.kind {
            Kind::Image(i) => f(&mut i.src),
            Kind::NowPlaying(np) => np.art.iter_mut().for_each(|a| f(&mut a.src)),
            Kind::Stack(s) => s.children.iter_mut().for_each(|c| node(c, f)),
            Kind::Section(s) => s.trailing.iter_mut().map(|t| &mut **t).chain(s.children.iter_mut()).for_each(|c| node(c, f)),
            Kind::Row(r) => r.accessories.iter_mut().for_each(|c| node(c, f)),
            Kind::Kv(k) => k.items.iter_mut().filter_map(|i| i.accessory.as_deref_mut()).for_each(|c| node(c, f)),
            _ => {}
        }
    }
    if let Some(p) = &mut view.pill {
        [&mut p.leading, &mut p.center, &mut p.trailing, &mut p.minimal].into_iter().flatten().for_each(|n| node(n, f));
    }
    view.pages.iter_mut().flat_map(|p| p.body.iter_mut()).for_each(|n| node(n, f));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 1x1 PNG.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("shima-images-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plugin/art")).unwrap();
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD.decode(PNG).unwrap();
        std::fs::write(root.join("plugin/art/a.png"), &png).unwrap();
        std::fs::write(root.join("outside.png"), &png).unwrap();
        root
    }

    #[test]
    fn only_files_inside_the_plugin_folder_resolve() {
        let root = folder("resolve");
        let dir = root.join("plugin");
        assert!(resolve(&dir, "art/a.png").is_ok());
        for bad in
            ["../outside.png", "art/../../outside.png", "./art/a.png", "/etc/passwd", "C:/Windows/win.ini", "art/a.png:stream", "art\\a.png", "art//a.png", "missing.png"]
        {
            assert!(resolve(&dir, bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("outside.png"), dir.join("link.png")).unwrap();
            std::os::unix::fs::symlink(&root, dir.join("up")).unwrap();
            assert_eq!(resolve(&dir, "link.png"), Err("leads out of the plugin folder".into()));
            assert!(resolve(&dir, "up/outside.png").is_err());
        }
        std::fs::write(dir.join("big.png"), vec![0u8; MAX_IMAGE_BYTES + 1]).unwrap();
        std::fs::write(dir.join("text.png"), b"not an image").unwrap();
        assert!(load(&dir, "big.png").is_err() && load(&dir, "text.png").is_err());
        assert_eq!(load(&dir, "art/a.png").as_deref(), Ok(format!("data:image/png;base64,{PNG}").as_str()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_source_is_loaded_once_per_run_and_swapped_in_once_ready() {
        let root = folder("apply");
        let mut view: View = serde_json::from_value(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "p", "title": "P", "body": [
            {"type": "image", "src": "plugin://art/a.png", "alt": "a"}, {"type": "stack", "children": [{"type": "image", "src": "plugin://nope.png", "alt": "b"}]}]}]}))
        .unwrap();
        let mut images = Images::default();
        let asked = images.apply(&mut view.clone(), true);
        assert_eq!(asked, ["plugin://art/a.png", "plugin://nope.png"]);
        assert!(images.apply(&mut view.clone(), true).is_empty(), "already loading");
        let failed = images.loaded(load_all(&root.join("plugin"), asked));
        assert_eq!(failed.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["plugin://nope.png"]);
        assert!(images.apply(&mut view, true).is_empty());
        let srcs = |v: &View| serde_json::to_string(v).unwrap();
        assert!(srcs(&view).contains("data:image/png;base64,") && srcs(&view).contains("plugin://nope.png"), "a failed one keeps its source");
        let mut builtin = Images::default();
        assert!(builtin.apply(&mut view.clone(), false).is_empty(), "a built-in has no folder");
        let _ = std::fs::remove_dir_all(&root);
    }
}
