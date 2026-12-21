//! Fallback fonts for the overlay, so mod names and settings in Cyrillic, Greek, accented
//! Latin, Japanese, Chinese or Korean show as text instead of boxes.
//!
//! ImGui's built-in font only has ASCII. When the overlay builds its font atlas, the
//! fonts Windows ships for each script are merged into it, each for its own glyph ranges
//! (glyphs the built-in font already has are kept). A player can add their own font file
//! with `[ui] fallback_font_path`, or turn all of this off with `fallback_fonts = false`.

use std::fs;
use std::path::{Path, PathBuf};

use imgui::{FontConfig, FontGlyphRanges, FontSource};

pub use crate::config::OverlayFontConfig;

/// Pixel size the overlay draws text at (the built-in font's size).
pub const FONT_SIZE_PIXELS: f32 = 13.0;

/// Fallback font files larger than this are not loaded.
pub const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// The scripts a fallback font is merged for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    /// Accented Latin, Greek, Cyrillic, general punctuation and currency signs.
    Western,
    /// Kana and common kanji.
    Japanese,
    /// Common simplified Chinese.
    Chinese,
    /// Hangul.
    Korean,
    /// All of the above (a player's own font file).
    All,
}

impl Script {
    fn ranges(self) -> Vec<FontGlyphRanges> {
        match self {
            Script::Western => vec![FontGlyphRanges::from_slice(WESTERN_RANGES)],
            Script::Japanese => vec![FontGlyphRanges::japanese()],
            Script::Chinese => vec![FontGlyphRanges::chinese_simplified_common()],
            Script::Korean => vec![FontGlyphRanges::korean()],
            Script::All => vec![
                FontGlyphRanges::from_slice(WESTERN_RANGES),
                FontGlyphRanges::japanese(),
                FontGlyphRanges::chinese_simplified_common(),
                FontGlyphRanges::korean(),
            ],
        }
    }
}

/// Latin-1, Latin Extended A/B and Additional, Greek, Cyrillic, punctuation, currency.
static WESTERN_RANGES: &[u32] = &[
    0x0020, 0x024F, 0x0370, 0x03FF, 0x0400, 0x052F, 0x1E00, 0x1EFF, 0x2000, 0x206F, 0x20A0, 0x20CF,
    0x2100, 0x214F, 0,
];

/// System font files to try for each script, in order (the first one found is used).
const SYSTEM_FONTS: [(Script, &[&str]); 4] = [
    (Script::Western, &["segoeui.ttf", "arial.ttf", "tahoma.ttf"]),
    (
        Script::Japanese,
        &["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"],
    ),
    (Script::Chinese, &["msyh.ttc", "simsun.ttc", "msyh.ttf"]),
    (Script::Korean, &["malgun.ttf", "gulim.ttc"]),
];

/// One font file to merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackFont {
    /// The font file.
    pub path: PathBuf,
    /// The scripts it is merged for.
    pub script: Script,
}

/// Finds a file in `dir`, ignoring case (font file names vary in case between Windows versions).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = dir.join(name);
    if exact.is_file() {
        return Some(exact);
    }
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
}

/// The Windows fonts folder (`%WINDIR%\Fonts`).
#[must_use]
pub fn system_fonts_dir() -> PathBuf {
    std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("Fonts")
}

/// The fonts to merge, in order: the player's own font, then one system font per script.
#[must_use]
pub fn plan_fallback_fonts(cfg: &OverlayFontConfig) -> Vec<FallbackFont> {
    let mut plan = Vec::new();
    if let Some(extra) = &cfg.extra_font {
        plan.push(FallbackFont {
            path: extra.clone(),
            script: Script::All,
        });
    }
    if !cfg.fallback_fonts {
        return plan;
    }
    let dir = cfg.fonts_dir.clone().unwrap_or_else(system_fonts_dir);
    for (script, names) in SYSTEM_FONTS {
        if let Some(path) = names.iter().find_map(|n| find_ci(&dir, n)) {
            plan.push(FallbackFont { path, script });
        }
    }
    plan
}

/// What [`build_font_atlas`] merged.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FontAtlasReport {
    /// Font files merged into the atlas.
    pub loaded: Vec<PathBuf>,
    /// Font files that could not be read, with the reason.
    pub failed: Vec<(PathBuf, String)>,
}

/// Font bytes stay alive for the process: ImGui copies them, but the slices passed in must
/// outlive the `add_font` call, and the atlas may be rebuilt when the device changes.
fn read_font(path: &Path) -> Result<&'static [u8], String> {
    type Loaded = Vec<(PathBuf, &'static [u8])>;
    static CACHE: std::sync::Mutex<Loaded> = std::sync::Mutex::new(Vec::new());
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, bytes)) = guard.iter().find(|(p, _)| p == path) {
        return Ok(bytes);
    }
    let len = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_FONT_FILE_BYTES {
        return Err(format!("{len} bytes is larger than {MAX_FONT_FILE_BYTES}"));
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() < 12 || !looks_like_font(&bytes) {
        return Err("not a TrueType/OpenType font file".to_owned());
    }
    let bytes: &'static [u8] = bytes.leak();
    guard.push((path.to_path_buf(), bytes));
    Ok(bytes)
}

/// TrueType, OpenType (CFF) or a TrueType collection.
fn looks_like_font(bytes: &[u8]) -> bool {
    matches!(
        &bytes[..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"ttcf" | b"true"
    )
}

/// Adds the built-in font plus every font in `plan` (merged) to `ctx`'s atlas at the default
/// [`FONT_SIZE_PIXELS`]. Call before the atlas texture is built. Files that can't be read are
/// skipped and reported.
pub fn build_font_atlas(ctx: &mut imgui::Context, plan: &[FallbackFont]) -> FontAtlasReport {
    build_font_atlas_scaled(ctx, plan, FONT_SIZE_PIXELS)
}

/// Adds the built-in font (or first loaded Western TrueType font for crisp HiDPI scaling) plus
/// every font in `plan` (merged) to `ctx`'s atlas at `size_pixels`.
pub fn build_font_atlas_scaled(
    ctx: &mut imgui::Context,
    plan: &[FallbackFont],
    size_pixels: f32,
) -> FontAtlasReport {
    let size_pixels = size_pixels.clamp(
        crate::overlay_layout::MIN_FONT_PIXELS,
        crate::overlay_layout::MAX_FONT_PIXELS,
    );
    let mut report = FontAtlasReport::default();
    let mut sources = vec![FontSource::DefaultFontData {
        config: Some(FontConfig {
            size_pixels,
            ..FontConfig::default()
        }),
    }];
    for font in plan {
        match read_font(&font.path) {
            Ok(data) => {
                for ranges in font.script.ranges() {
                    sources.push(FontSource::TtfData {
                        data,
                        size_pixels,
                        config: Some(FontConfig {
                            glyph_ranges: ranges,
                            // One horizontal sample keeps the CJK atlas small.
                            oversample_h: 1,
                            oversample_v: 1,
                            pixel_snap_h: true,
                            ..FontConfig::default()
                        }),
                    });
                }
                report.loaded.push(font.path.clone());
            }
            Err(e) => report.failed.push((font.path.clone(), e)),
        }
    }
    let fonts = ctx.fonts();
    fonts.clear();
    fonts.add_font(&sources);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(unsafe_code)] // test-only glyph lookup through imgui-sys
    fn has_glyph(ctx: &mut imgui::Context, ch: char) -> bool {
        let atlas = ctx.fonts();
        let id = atlas.fonts()[0];
        let font = atlas.get_font(id).unwrap();
        let raw = std::ptr::from_ref(font)
            .cast::<imgui::sys::ImFont>()
            .cast_mut();
        // SAFETY: `Font` is a transparent wrapper of `ImFont` (imgui's `RawCast`), the atlas
        // is built, and the lookup only reads.
        !unsafe { imgui::sys::ImFont_FindGlyphNoFallback(raw, ch as _) }.is_null()
    }

    /// Builds an atlas in a fresh context. Hold the returned guard while using the context.
    fn built(
        plan: &[FallbackFont],
    ) -> (
        std::sync::MutexGuard<'static, ()>,
        imgui::Context,
        FontAtlasReport,
        [u32; 2],
    ) {
        let guard = crate::IMGUI_CONTEXT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut ctx = imgui::Context::create();
        ctx.set_ini_filename(None);
        let report = build_font_atlas(&mut ctx, plan);
        let tex = ctx.fonts().build_rgba32_texture();
        let size = [tex.width, tex.height];
        (guard, ctx, report, size)
    }

    /// Segoe UI ships with every Windows, CI runners included.
    fn western_font() -> Option<PathBuf> {
        Some(system_fonts_dir().join("segoeui.ttf")).filter(|p| p.is_file())
    }

    #[test]
    fn built_in_font_alone_has_ascii_only() {
        let (_guard, mut ctx, report, _) = built(&[]);
        assert!(report.loaded.is_empty());
        assert!(has_glyph(&mut ctx, 'A'));
        assert!(!has_glyph(&mut ctx, 'Ж'));
    }

    #[test]
    fn a_fallback_font_adds_cyrillic_and_greek() {
        let Some(path) = western_font() else {
            eprintln!("no Segoe UI here; skipped");
            return;
        };
        let (_guard, mut ctx, report, size) = built(&[FallbackFont {
            path,
            script: Script::Western,
        }]);
        assert_eq!(report.loaded.len(), 1, "{report:?}");
        for ch in ['A', 'é', 'Ж', 'Ω', '€'] {
            assert!(has_glyph(&mut ctx, ch), "missing {ch}");
        }
        assert!(size[0] <= 4096 && size[1] <= 4096, "atlas {size:?}");
    }

    #[test]
    fn system_fonts_cover_cjk_where_installed() {
        let plan = plan_fallback_fonts(&OverlayFontConfig::default());
        if plan.is_empty() {
            eprintln!("no Windows fonts here; skipped");
            return;
        }
        let (_guard, mut ctx, report, size) = built(&plan);
        assert!(report.failed.is_empty(), "{report:?}");
        for (script, ch) in [
            (Script::Western, 'Ж'),
            (Script::Japanese, 'あ'),
            (Script::Chinese, '中'),
            (Script::Korean, '한'),
        ] {
            if plan.iter().any(|f| f.script == script) {
                assert!(has_glyph(&mut ctx, ch), "{script:?}: missing {ch}");
            }
        }
        // Every script at once still fits a texture every DX12 GPU supports.
        assert!(size[0] <= 16384 && size[1] <= 16384, "atlas {size:?}");
        eprintln!("atlas {size:?} from {:?}", report.loaded);
    }

    #[test]
    fn plan_prefers_the_players_font_and_can_be_turned_off() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("SEGOEUI.TTF"), b"x").unwrap();
        fs::write(tmp.path().join("malgun.ttf"), b"x").unwrap();
        let mine = tmp.path().join("mine.otf");
        let cfg = OverlayFontConfig {
            fallback_fonts: true,
            extra_font: Some(mine.clone()),
            fonts_dir: Some(tmp.path().to_path_buf()),
        };
        let plan = plan_fallback_fonts(&cfg);
        let scripts: Vec<Script> = plan.iter().map(|f| f.script).collect();
        assert_eq!(scripts, vec![Script::All, Script::Western, Script::Korean]);
        assert_eq!(plan[0].path, mine);

        let off = plan_fallback_fonts(&OverlayFontConfig {
            fallback_fonts: false,
            extra_font: None,
            ..cfg
        });
        assert!(off.is_empty());
    }

    #[test]
    fn unreadable_or_fake_fonts_are_skipped_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake.ttf");
        fs::write(&fake, b"definitely not a font file").unwrap();
        let (_guard, mut ctx, report, _) = built(&[
            FallbackFont {
                path: fake,
                script: Script::All,
            },
            FallbackFont {
                path: tmp.path().join("missing.ttf"),
                script: Script::Korean,
            },
        ]);
        assert_eq!(report.failed.len(), 2, "{report:?}");
        assert!(has_glyph(&mut ctx, 'A'));
    }
}
