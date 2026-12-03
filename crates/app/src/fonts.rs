//! The system's own interface font instead of egui's built-in one: SF Pro on
//! macOS, Segoe UI Variable on Windows 11 (Segoe UI on Windows 10). Read
//! from the system at start-up, never shipped with the app (SF Pro may only
//! be used on Apple systems anyway). egui's fonts stay behind them as a
//! fallback, for missing glyphs and for systems without these files.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, FontTweak};
use eframe::epaint::text::VariationCoords;

/// Family for labels that must stand out (status, buttons): semibold.
const STRONG: &str = "strong";

/// Semibold text in the system font.
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

/// Where to find the regular and the semibold face. A variable font is one
/// file read at two weights; older systems have two static files.
enum Source {
    Variable(PathBuf),
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Static { regular: PathBuf, semibold: PathBuf },
}

fn sources() -> Vec<Source> {
    #[cfg(target_os = "macos")]
    {
        vec![Source::Variable("/System/Library/Fonts/SFNS.ttf".into())]
    }
    #[cfg(target_os = "windows")]
    {
        let fonts = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
        vec![
            Source::Variable(fonts.join("SegUIVar.ttf")),
            Source::Static { regular: fonts.join("segoeui.ttf"), semibold: fonts.join("seguisb.ttf") },
        ]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        vec![]
    }
}

fn weight(w: f32) -> FontTweak {
    FontTweak { coords: VariationCoords::new([(b"wght", w)]), ..FontTweak::default() }
}

/// The two faces, or None when this system has neither font.
fn load() -> Option<(FontData, FontData, String)> {
    for s in sources() {
        match s {
            Source::Variable(p) => {
                if let Ok(bytes) = std::fs::read(&p) {
                    let regular = FontData::from_owned(bytes.clone()).tweak(weight(400.0));
                    let semibold = FontData::from_owned(bytes).tweak(weight(600.0));
                    return Some((regular, semibold, p.display().to_string()));
                }
            }
            Source::Static { regular, semibold } => {
                if let (Ok(r), Ok(b)) = (std::fs::read(&regular), std::fs::read(&semibold)) {
                    return Some((FontData::from_owned(r), FontData::from_owned(b), regular.display().to_string()));
                }
            }
        }
    }
    None
}

/// Puts the system font in front of egui's. Always defines the "strong"
/// family, so [`strong`] works even when the system font is missing.
pub fn install(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let fallback = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut strong = fallback.clone();
    match load() {
        Some((regular, semibold, path)) => {
            defs.font_data.insert("system".into(), Arc::new(regular));
            defs.font_data.insert("system-semibold".into(), Arc::new(semibold));
            defs.families.entry(FontFamily::Proportional).or_default().insert(0, "system".into());
            strong.insert(0, "system-semibold".into());
            crate::log::info(format!("font: {path}"));
        }
        None => crate::log::info("font: system font not found, using the built-in one"),
    }
    defs.families.insert(FontFamily::Name(STRONG.into()), strong);
    ctx.set_fonts(defs);
}
