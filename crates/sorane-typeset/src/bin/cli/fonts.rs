// SPDX-License-Identifier: MIT OR Apache-2.0

//! CLI font argument parsing, auto-discovery, and explicit [`FontBundle`] loading.

use std::path::{Path, PathBuf};

use sorane_typeset::font::{FontBundle, FontRole};

use super::args::{CliConfig, FontArg, MAX_CLI_FONT_BYTES, NamedFontArg, read_bounded_bytes_cli};

pub(crate) fn parse_font_spec(spec: &str) -> Result<(PathBuf, Option<u32>), String> {
    if let Some((path, idx_str)) = spec.rsplit_once(':')
        && !path.is_empty()
        && !idx_str.is_empty()
    {
        if idx_str == "*" {
            return Ok((PathBuf::from(path), None));
        }
        if idx_str.chars().all(|c| c.is_ascii_digit()) {
            let idx = idx_str
                .parse::<u32>()
                .map_err(|e| format!("invalid font face index in {spec:?}: {e}"))?;
            return Ok((PathBuf::from(path), Some(idx)));
        }
    }
    Ok((PathBuf::from(spec), Some(0)))
}

pub(crate) fn parse_font_collection_arg(raw: &str) -> Result<FontArg, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--font-collection requires a path".to_owned());
    }
    let (role, path) = if let Some((prefix, rest)) = trimmed.split_once(':') {
        let parsed_role = match prefix.trim().to_ascii_lowercase().as_str() {
            "regular" | "normal" => Some(FontRole::Regular),
            "bold" => Some(FontRole::Bold),
            "italic" | "oblique" => Some(FontRole::Italic),
            "bold-italic" | "bold_italic" | "bolditalic" => Some(FontRole::BoldItalic),
            "mono" | "monospace" => Some(FontRole::Mono),
            "cjk" | "cjk-fallback" => Some(FontRole::CjkFallback),
            _ => None,
        };
        if let Some(r) = parsed_role {
            (r, rest.trim())
        } else {
            (FontRole::CjkFallback, trimmed)
        }
    } else {
        (FontRole::CjkFallback, trimmed)
    };
    if path.is_empty() {
        return Err(format!("missing font collection path in {raw:?}"));
    }
    Ok(FontArg {
        role,
        spec: format!("{path}:*"),
    })
}

fn load_auto_fonts(bundle: &mut FontBundle) {
    let candidates: &[(FontRole, &[(&str, u32)])] = &[
        (
            FontRole::Regular,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Helvetica.ttc", 0),
                (r"C:\Windows\Fonts\segoeui.ttf", 0),
                (r"C:\Windows\Fonts\arial.ttf", 0),
            ],
        ),
        (
            FontRole::Bold,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Helvetica.ttc", 1),
                (r"C:\Windows\Fonts\segoeuib.ttf", 0),
                (r"C:\Windows\Fonts\arialbd.ttf", 0),
            ],
        ),
        (
            FontRole::Italic,
            &[
                (
                    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf",
                    0,
                ),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Italic.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Supplemental/Arial Italic.ttf", 0),
                (r"C:\Windows\Fonts\segoeuii.ttf", 0),
                (r"C:\Windows\Fonts\ariali.ttf", 0),
            ],
        ),
        (
            FontRole::BoldItalic,
            &[
                (
                    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-BoldOblique.ttf",
                    0,
                ),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationSans-BoldItalic.ttf",
                    0,
                ),
                (
                    "/System/Library/Fonts/Supplemental/Arial Bold Italic.ttf",
                    0,
                ),
                (r"C:\Windows\Fonts\segoeuiz.ttf", 0),
                (r"C:\Windows\Fonts\arialbi.ttf", 0),
            ],
        ),
        (
            FontRole::Mono,
            &[
                ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
                (
                    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
                    0,
                ),
                ("/System/Library/Fonts/Menlo.ttc", 0),
                (r"C:\Windows\Fonts\consola.ttf", 0),
            ],
        ),
        (
            FontRole::CjkFallback,
            &[
                ("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf", 0),
                ("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc", 0),
                ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
                ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
                ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
                (r"C:\Windows\Fonts\YuGothR.ttc", 0),
                (r"C:\Windows\Fonts\yugothic.ttf", 0),
                (r"C:\Windows\Fonts\meiryo.ttc", 0),
                (r"C:\Windows\Fonts\msgothic.ttc", 0),
            ],
        ),
    ];

    for (role, paths) in candidates {
        for (path, face_index) in *paths {
            let p = Path::new(path);
            if p.is_file()
                && let Ok(bytes) = read_bounded_bytes_cli(p, MAX_CLI_FONT_BYTES, "auto-font")
                && bundle.add_font(*role, bytes, *face_index).is_ok()
            {
                break;
            }
        }
    }
}

pub(crate) fn parse_named_font_arg(raw: &str) -> Result<NamedFontArg, String> {
    let Some((lhs, rhs)) = raw.split_once('=') else {
        return Err(format!(
            "invalid --font-family {raw:?}; expected NAME[:bold|:italic|:bold-italic|:WEIGHT[:italic]]=PATH[:INDEX]"
        ));
    };
    let spec = rhs.trim();
    if spec.is_empty() {
        return Err(format!("missing font path in --font-family {raw:?}"));
    }
    let mut parts = lhs.split(':');
    let family = parts.next().unwrap_or("").trim();
    if family.is_empty() {
        return Err(format!("missing font family name in --font-family {raw:?}"));
    }
    let mut weight = 400_u16;
    let mut italic = false;
    for mod_tok in parts {
        let m = mod_tok.trim().to_ascii_lowercase();
        match m.as_str() {
            "" | "regular" | "normal" => {}
            "bold" => weight = 700,
            "italic" | "oblique" => italic = true,
            "bold-italic" | "bold_italic" | "bolditalic" => {
                weight = 700;
                italic = true;
            }
            num if num.chars().all(|c| c.is_ascii_digit()) => {
                let w = num
                    .parse::<u16>()
                    .map_err(|e| format!("invalid font weight in --font-family {raw:?}: {e}"))?;
                weight = w.clamp(100, 900);
            }
            other => {
                return Err(format!(
                    "unknown font style modifier {other:?} in --font-family {raw:?}"
                ));
            }
        }
    }
    Ok(NamedFontArg {
        family: family.to_owned(),
        weight,
        italic,
        spec: spec.to_owned(),
    })
}

pub(crate) fn load_fonts(cfg: &CliConfig) -> Result<FontBundle, String> {
    let mut bundle = FontBundle::new();
    for entry in &cfg.fonts {
        let (path, face_index) = parse_font_spec(&entry.spec)?;
        let bytes = read_bounded_bytes_cli(&path, MAX_CLI_FONT_BYTES, "font")?;
        match face_index {
            Some(idx) => {
                bundle
                    .add_font(entry.role, bytes, idx)
                    .map_err(|e| format!("failed to load font {}:{idx}: {e}", path.display()))?;
            }
            None => {
                bundle.add_font_collection(entry.role, bytes).map_err(|e| {
                    format!("failed to load font collection {}: {e}", path.display())
                })?;
            }
        }
    }
    for entry in &cfg.named_fonts {
        let (path, face_index) = parse_font_spec(&entry.spec)?;
        let bytes = read_bounded_bytes_cli(&path, MAX_CLI_FONT_BYTES, "font")?;
        match face_index {
            Some(idx) => {
                bundle
                    .add_named_font(&entry.family, entry.weight, entry.italic, bytes, idx)
                    .map_err(|e| {
                        format!(
                            "failed to load named font {:?} from {}:{idx}: {e}",
                            entry.family,
                            path.display()
                        )
                    })?;
            }
            None => {
                bundle
                    .add_named_font_collection(&entry.family, entry.weight, entry.italic, bytes)
                    .map_err(|e| {
                        format!(
                            "failed to load named font collection {:?} from {}: {e}",
                            entry.family,
                            path.display()
                        )
                    })?;
            }
        }
    }
    if cfg.auto_fonts && bundle.is_empty() {
        load_auto_fonts(&mut bundle);
    }
    if bundle.is_empty() {
        return Err(
            "no fonts loaded; pass explicit --font-regular/--font-bold/--font-cjk/--font-family flags (or opt into --auto-fonts)"
                .to_owned(),
        );
    }
    Ok(bundle)
}
