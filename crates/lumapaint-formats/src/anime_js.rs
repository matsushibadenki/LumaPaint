//! Standalone Anime.js player using PNG frames supplied by the Rust renderer.
use base64::{display::Base64Display, engine::general_purpose::STANDARD};
use std::{collections::HashMap, fmt::Write};

const MAX_HTML_BYTES: usize = 64 * 1024 * 1024;
const MAX_RENDER_PIXELS: u64 = 1 << 30;
const LIBRARY: &str = include_str!("../../../vendor/animejs/anime.umd.min.js");
const LICENSE: &str = include_str!("../../../third-party-notices/Anime.js-MIT.txt");
const LIMIT: &str = "Anime.js export exceeds its frame or file size limit. Shorten the work area or reduce canvas size. / Anime.jsの書き出し上限を超えています。ワークエリアを短くするか、カンバスを縮小してください。 / Anime.js 导出超出帧数或文件大小限制。请缩短工作区域或缩小画布。";

/// Return None from render to extend the preceding picture by one frame.
pub fn html(
    width: u32,
    height: u32,
    fps: u32,
    frames: u32,
    looping: bool,
    mut render: impl FnMut(u32) -> Result<Option<Vec<u8>>, String>,
) -> Result<Vec<u8>, String> {
    use sha2::{Digest, Sha256};
    let pixels = u64::from(width) * u64::from(height);
    if !(1..=16_777_216).contains(&pixels)
        || !(1..=120).contains(&fps)
        || !(1..=18_000).contains(&frames)
    {
        return Err(LIMIT.into());
    }

    let mut html = String::from(include_str!("anime_js/player.html"));
    writeln!(
        html,
        "<!--\n{LICENSE}\n-->\n<script>{LIBRARY}</script>\n<script>"
    )
    .unwrap();
    html.push_str("const assets = [\n");
    let mut frame_assets = Vec::with_capacity(frames as usize);
    let mut assets = HashMap::new();
    let mut render_pixels = 0;
    for frame in 0..frames {
        let asset = if let Some(png) = render(frame)? {
            render_pixels += pixels;
            if render_pixels > MAX_RENDER_PIXELS {
                return Err(LIMIT.into());
            }
            let digest: [u8; 32] = Sha256::digest(&png).into();
            let next = assets.len();
            let index = *assets.entry(digest).or_insert(next);
            if index == next {
                let encoded = png.len().div_ceil(3).saturating_mul(4);
                // Keep room for the frame index and the player after adding the asset.
                if html.len().saturating_add(encoded) > MAX_HTML_BYTES - 256 * 1024 {
                    return Err(LIMIT.into());
                }
                writeln!(
                    html,
                    "'data:image/png;base64,{}',",
                    Base64Display::new(&png, &STANDARD)
                )
                .unwrap();
            }
            index
        } else {
            *frame_assets
                .last()
                .ok_or("Missing initial animation frame")?
        };
        frame_assets.push(asset);
    }
    writeln!(
        html,
        "];\nconst frameAssets = {frame_assets:?};\nconst settings = {{ width: {width}, height: {height}, fps: {fps}, looping: {looping} }};"
    )
    .unwrap();
    html.push_str(include_str!("anime_js/player.js"));
    html.push_str("\n</script>\n");
    Ok(html.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_player_reuses_held_and_repeated_images() {
        let html = html(10, 20, 120, 4, true, |frame| match frame {
            1 => Ok(None),
            2 => Ok(Some(vec![2])),
            _ => Ok(Some(vec![1])),
        })
        .unwrap();
        let html = String::from_utf8(html).unwrap();
        assert!(html.contains("const frameAssets = [0, 0, 1, 0]"));
        assert!(html.contains("width: 10, height: 20, fps: 120, looping: true"));
        assert_eq!(html.matches("'data:image/png;base64,").count(), 2);
        assert!(html.contains("Anime.js - UMD minified bundle"));
        assert!(html.contains("@version v5.0.0"));
        assert!(html.contains("anime.createTimer"));
        assert!(html.contains("The MIT License"));
    }

    #[test]
    fn invalid_bounds_and_missing_initial_picture_fail() {
        assert!(html(4097, 4096, 24, 1, false, |_| panic!()).is_err());
        assert!(html(10, 20, 0, 1, false, |_| panic!()).is_err());
        assert!(html(10, 20, 24, 0, false, |_| panic!()).is_err());
        assert!(html(10, 20, 24, 1, false, |_| Ok(None)).is_err());
    }
}
