use super::images;
use anyhow::{Result, ensure};
use image::RgbaImage;
use ratspace_component::workspace::Input;
use std::{io::Read, path::PathBuf, time::Duration};

#[derive(PartialEq)]
pub(super) enum Sample {
    Path(PathBuf, Option<(std::time::SystemTime, u64, u64)>),
    Text(String),
}

impl Sample {
    pub fn from(input: &Input) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let get = |key: &str| input.state.get(key)?.as_str().filter(|s| !s.is_empty());
        if input.remote.is_none()
            && let Some(path) = get("screenshot").or_else(|| get("file"))
        {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return None;
            }
            let stamp = path
                .symlink_metadata()
                .ok()
                .and_then(|m| Some((m.modified().ok()?, m.len(), m.ino())));
            return Some(Self::Path(path, stamp));
        }
        get("text")
            .or_else(|| get("latest"))
            .map(|s| Self::Text(s.into()))
    }

    pub fn load(&self) -> Result<Content> {
        let path = match self {
            Self::Text(s) => return Ok(Content::Text(s.clone())),
            Self::Path(path, _) => path,
        };
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png"))
        {
            let image = images::png(path)?;
            ensure!(
                u64::from(image.width()) * u64::from(image.height()) <= 16_777_216,
                "PNG too large"
            );
            return Ok(Content::Pixels(image.into_rgba8()));
        }
        let mut text = String::new();
        const LIMIT: u64 = 256 * 1024;
        images::regular(path)?
            .take(LIMIT + 1)
            .read_to_string(&mut text)?;
        ensure!(
            text.len() as u64 <= LIMIT && !text.contains('\0'),
            "Choose a text file up to 256 KiB"
        );
        Ok(Content::Text(text))
    }
}

pub(super) enum Content {
    Text(String),
    Pixels(RgbaImage),
}

pub(super) struct ResultView {
    pub patch: String,
    pub image: Option<RgbaImage>,
}

pub(super) fn compare(first: &Content, last: &Content) -> Result<ResultView> {
    match (first, last) {
        (Content::Text(a), Content::Text(b)) => {
            let patch = if a == b {
                "No changes".into()
            } else {
                similar::TextDiff::configure()
                    .timeout(Duration::from_millis(150))
                    .diff_lines(a, b)
                    .unified_diff()
                    .header("before", "after")
                    .to_string()
            };
            Ok(ResultView { patch, image: None })
        }
        (Content::Pixels(a), Content::Pixels(b)) => {
            let w = a.width().max(b.width());
            let h = a.height().max(b.height());
            ensure!(
                u64::from(w) * u64::from(h) <= 16_777_216,
                "Combined image too large"
            );
            let mut changed = 0;
            let image = RgbaImage::from_fn(w, h, |x, y| {
                let left = a.get_pixel_checked(x, y);
                let right = b.get_pixel_checked(x, y);
                if left != right {
                    changed += 1;
                    image::Rgba([255, 176, 49, 255])
                } else if let Some(p) = left {
                    image::Rgba([p[0] / 3, p[1] / 3, p[2] / 3, 255])
                } else {
                    image::Rgba([0, 0, 0, 0])
                }
            });
            Ok(ResultView {
                patch: format!("{changed} changed pixels · {w} × {h}"),
                image: Some(image),
            })
        }
        _ => anyhow::bail!("Choose two images or two text inputs"),
    }
}

#[test]
fn pixel_diff_includes_resizes_and_alpha() {
    let a = Content::Pixels(RgbaImage::new(1, 2));
    let mut b = RgbaImage::new(2, 1);
    b.get_pixel_mut(0, 0)[3] = 255;
    let view = compare(&a, &Content::Pixels(b)).unwrap();
    assert!(view.patch.starts_with("3 changed"));
    assert_eq!(view.image.unwrap().get_pixel(1, 1)[3], 0);
}
