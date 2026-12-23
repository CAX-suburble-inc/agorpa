//! App icons for the window: the `Icon=` of the app's launcher, found in the icon theme.
//! PNG only (no SVG engine, to keep the window small); anything else gets the plain
//! fallback the screens draw themselves. Nothing here touches the network.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Sizes tried, nearest to what is drawn (28 px, up to 2x) first.
const SIZES: [&str; 6] = ["48x48", "64x64", "32x32", "128x128", "96x96", "256x256"];

#[derive(Default)]
pub struct Icons {
    /// Launcher file name (without `.desktop`) and display name, to the `Icon=` value.
    by_id: HashMap<String, String>,
    by_name: HashMap<String, String>,
    roots: Vec<PathBuf>,
    themes: Vec<String>,
    cache: RefCell<HashMap<String, Option<Image>>>,
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs = Vec::new();
    match std::env::var_os("XDG_DATA_HOME") {
        Some(d) if !d.is_empty() => dirs.push(PathBuf::from(d)),
        _ => dirs.extend(home.iter().map(|h| h.join(".local/share"))),
    }
    let system = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let system = if system.is_empty() {
        "/usr/local/share:/usr/share".to_owned()
    } else {
        system
    };
    dirs.extend(
        system
            .split(':')
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
    );
    dirs.push("/var/lib/snapd/desktop".into());
    dirs.push("/var/lib/flatpak/exports/share".into());
    dirs.extend(
        home.iter()
            .map(|h| h.join(".local/share/flatpak/exports/share")),
    );
    dirs
}

/// (Name, Icon) from the `[Desktop Entry]` group, unlocalised.
fn read_entry(text: &str) -> Option<(String, String)> {
    let (mut name, mut icon, mut inside) = (None, None, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
        } else if inside {
            if let Some(v) = line.strip_prefix("Name=") {
                name.get_or_insert(v.to_owned());
            } else if let Some(v) = line.strip_prefix("Icon=") {
                icon.get_or_insert(v.to_owned());
            }
        }
    }
    Some((name?, icon?))
}

impl Icons {
    pub fn load() -> Icons {
        let dirs = data_dirs();
        let mut icons = Icons::default();
        for dir in &dirs {
            let Ok(entries) = std::fs::read_dir(dir.join("applications")) else {
                continue;
            };
            for e in entries.flatten() {
                let path = e.path();
                let Some(id) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_suffix(".desktop"))
                else {
                    continue;
                };
                let Some((name, icon)) = std::fs::read_to_string(&path)
                    .ok()
                    .as_deref()
                    .and_then(read_entry)
                else {
                    continue;
                };
                // The first folder in the search order wins, as for the desktop itself.
                icons
                    .by_id
                    .entry(id.to_owned())
                    .or_insert_with(|| icon.clone());
                icons.by_name.entry(name).or_insert(icon);
            }
        }
        let home = std::env::var_os("HOME").map(PathBuf::from);
        icons.roots = dirs.iter().map(|d| d.join("icons")).collect();
        icons.roots.extend(home.map(|h| h.join(".icons")));
        icons.roots.push("/usr/share/pixmaps".into());
        let theme = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "icon-theme"])
            .output()
            .ok()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .trim_matches('\'')
                    .to_owned()
            })
            .unwrap_or_default();
        // "Yaru-magenta" inherits "Yaru": try both, then the fallback every theme has.
        for t in [
            theme.clone(),
            theme.split('-').next().unwrap_or("").to_owned(),
            "Yaru".into(),
            "Adwaita".into(),
            "hicolor".into(),
        ] {
            if !t.is_empty() && !icons.themes.contains(&t) {
                icons.themes.push(t);
            }
        }
        icons
    }

    /// The icon for a launcher ID (`org.gnome.Nautilus.desktop`) or a display name.
    pub fn app(&self, id_or_name: &str) -> Option<Image> {
        if let Some(hit) = self.cache.borrow().get(id_or_name) {
            return hit.clone();
        }
        let id = id_or_name.strip_suffix(".desktop").unwrap_or(id_or_name);
        let icon = self.by_id.get(id).or_else(|| self.by_name.get(id_or_name));
        let image = icon.and_then(|i| self.find(i)).and_then(|p| load(&p));
        self.cache
            .borrow_mut()
            .insert(id_or_name.to_owned(), image.clone());
        image
    }

    fn find(&self, icon: &str) -> Option<PathBuf> {
        if icon.starts_with('/') {
            return Some(PathBuf::from(icon))
                .filter(|p| p.extension().is_some_and(|e| e == "png" || e == "svg") && p.exists());
        }
        // An icon name is a plain name: nothing that could walk out of the folders.
        if icon.is_empty() || icon.contains('/') || icon.contains("..") {
            return None;
        }
        for theme in &self.themes {
            for root in &self.roots {
                for size in SIZES {
                    let p = root
                        .join(theme)
                        .join(size)
                        .join("apps")
                        .join(format!("{icon}.png"));
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
        if let Some(p) = self
            .roots
            .iter()
            .map(|r| r.join(format!("{icon}.png")))
            .find(|p| p.exists())
        {
            return Some(p);
        }
        // Only now the vector ones: they cost more to draw than a PNG at the right size.
        for theme in &self.themes {
            for root in &self.roots {
                for dir in ["scalable", "48x48", "64x64", "32x32"] {
                    let p = root
                        .join(theme)
                        .join(dir)
                        .join("apps")
                        .join(format!("{icon}.svg"));
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }
}

/// A PNG (decoded here) or an SVG (drawn by Slint) as an image.
fn load(path: &Path) -> Option<Image> {
    if path.extension().is_some_and(|e| e == "svg") {
        // A launcher's icon is a few KB; a huge file is not an icon.
        return (std::fs::metadata(path).ok()?.len() < 512 * 1024)
            .then(|| Image::load_from_path(path).ok())
            .flatten();
    }
    decode(path)
}

/// A PNG as a Slint image, at most 8 MB of pixels; None if it is anything else.
fn decode(path: &Path) -> Option<Image> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if u64::from(info.width) * u64::from(info.height) > 2048 * 1024 {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (frame.width, frame.height);
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    let pixels = out.make_mut_slice();
    let data = &buf[..frame.buffer_size()];
    for (i, px) in pixels.iter_mut().enumerate() {
        let c = |n: usize| data.get(i * n..(i + 1) * n);
        *px = match (
            frame.color_type,
            c(match frame.color_type {
                png::ColorType::Grayscale => 1,
                png::ColorType::GrayscaleAlpha => 2,
                png::ColorType::Rgb => 3,
                _ => 4,
            }),
        ) {
            (png::ColorType::Grayscale, Some(g)) => Rgba8Pixel::new(g[0], g[0], g[0], 255),
            (png::ColorType::GrayscaleAlpha, Some(g)) => Rgba8Pixel::new(g[0], g[0], g[0], g[1]),
            (png::ColorType::Rgb, Some(p)) => Rgba8Pixel::new(p[0], p[1], p[2], 255),
            (_, Some(p)) => Rgba8Pixel::new(p[0], p[1], p[2], p[3]),
            _ => return None,
        };
    }
    Some(Image::from_rgba8(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_gives_its_name_and_icon_and_nothing_else() {
        let text = "[Desktop Action x]\nName=Other\nIcon=no\n[Desktop Entry]\nName=Files\nName[de]=Dateien\nIcon=org.gnome.Nautilus\nExec=nautilus\n";
        assert_eq!(
            read_entry(text),
            Some(("Files".into(), "org.gnome.Nautilus".into()))
        );
        assert_eq!(read_entry("[Desktop Entry]\nName=NoIcon\n"), None);
    }

    #[test]
    fn an_icon_name_cannot_walk_out_of_the_theme_folders() {
        let icons = Icons {
            roots: vec!["/usr/share/icons".into()],
            themes: vec!["hicolor".into()],
            ..Icons::default()
        };
        assert!(icons.find("../../../etc/passwd").is_none());
        assert!(icons.find("a/b").is_none());
        assert!(icons.find("/etc/passwd").is_none());
    }

    /// Run by hand on a desktop: how many of this computer's launchers get a PNG icon.
    #[test]
    #[ignore = "reads this computer's launchers and icon theme"]
    fn how_many_real_launchers_get_an_icon() {
        let icons = Icons::load();
        let ids: Vec<String> = icons.by_id.keys().cloned().collect();
        let hits = ids.iter().filter(|id| icons.app(id).is_some()).count();
        println!(
            "{hits} of {} launchers have an icon (themes: {:?})",
            ids.len(),
            icons.themes
        );
    }
}
