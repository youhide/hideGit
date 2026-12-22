//! Pictures out of a repository, decoded so that none of them can do more than
//! fail to be shown.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use gpui::{
    App, Asset, Image, ImageCacheError, ImageFormat, ImageSource, IntoElement, ObjectFit,
    RenderImage, SharedString, SvgRenderer, Window, div, img, prelude::*,
};
use hidegit_app::contained::contained;
use hidegit_app::i18n::Catalogue;
use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, Frame, ImageReader, ImageResult, Rgba};

use crate::theme::Theme;

/// The most pixels a picture may have, all of its frames together. Decoded they
/// are four bytes each, and a small file can ask for any number of them.
const MOST_PIXELS: u64 = 64_000_000;

/// The content of a file as a picture, if its name says that it is one.
pub fn image(path: &Path, bytes: &[u8]) -> Option<Arc<Image>> {
    let ending = path.extension()?.to_str()?.to_lowercase();
    let format = match ending.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "bmp" => ImageFormat::Bmp,
        "ico" => ImageFormat::Ico,
        "tif" | "tiff" => ImageFormat::Tiff,
        _ => return None,
    };
    (!bytes.is_empty()).then(|| Arc::new(Image::from_bytes(format, bytes.to_vec())))
}

/// A picture fitted to the room there is. It has a border, because a picture may
/// end in the colour of the window.
pub fn framed(picture: Arc<Image>, at: usize, text: &Catalogue, theme: Theme) -> impl IntoElement {
    let broken = text.get("diff.picture.broken").to_owned();
    div()
        .flex_1()
        .min_h_0()
        .p_3()
        .flex()
        .items_center()
        .justify_center()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .child(
            img(decoded(picture))
                .id(("picture", at))
                .max_w_full()
                .max_h_full()
                .object_fit(ObjectFit::ScaleDown)
                .with_fallback(move || {
                    div()
                        .debug_selector(|| format!("picture-broken-{at}"))
                        .text_color(theme.muted)
                        .child(broken.clone())
                        .into_any_element()
                }),
        )
}

/// The picture once it is decoded, which GPUI asks for on every frame.
fn decoded(picture: Arc<Image>) -> ImageSource {
    (move |window: &mut Window, cx: &mut App| window.use_asset::<Decoded>(&picture, cx)).into()
}

/// What [`decode`] makes of a picture, kept by GPUI for as long as it runs.
///
/// GPUI has a decoder of its own that does the same, and a panic in it closes the
/// window.
enum Decoded {}

impl Asset for Decoded {
    type Source = Arc<Image>;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        picture: Arc<Image>,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let failed = |why| ImageCacheError::Asset(SharedString::new_static(why));
            contained("a picture's decoder", || {
                decode(&picture, renderer, MOST_PIXELS)
            })
            .ok_or_else(|| failed("its decoder panicked"))?
        }
    }
}

/// Decodes a picture of no more than `most` pixels.
fn decode(
    picture: &Image,
    renderer: SvgRenderer,
    most: u64,
) -> Result<Arc<RenderImage>, ImageCacheError> {
    #[cfg(any(test, feature = "fixtures"))]
    assert!(
        !picture
            .bytes()
            .starts_with(hidegit_app::contained::TRIPWIRE.as_bytes()),
        "on purpose"
    );

    let bytes = Cursor::new(picture.bytes());
    let format = match picture.format() {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Ico => image::ImageFormat::Ico,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Svg | ImageFormat::Pnm => {
            return Err(ImageCacheError::Asset("not a picture hideGit shows".into()));
        }
    };
    let unread = |error| ImageCacheError::Image(Arc::new(error));
    let (width, height) = ImageReader::with_format(bytes.clone(), format)
        .into_dimensions()
        .map_err(unread)?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > most {
        return Err(ImageCacheError::Asset(
            format!("{width} by {height} pixels are too many").into(),
        ));
    }

    // Every frame of an animation is as large as the whole.
    let most = (most / pixels.max(1)).max(1);
    let moving = match format {
        image::ImageFormat::Gif => {
            let decoder = GifDecoder::new(bytes).map_err(unread)?;
            Some(frames(decoder, most))
        }
        image::ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(bytes).map_err(unread)?;
            decoder.has_animation().then(|| {
                // Its own is a hint, and would cover what is behind it.
                let _ = decoder.set_background_color(Rgba([0; 4]));
                frames(decoder, most)
            })
        }
        _ => None,
    };
    match moving {
        Some(frames) if frames.is_empty() => {
            Err(ImageCacheError::Asset("it has no frame to show".into()))
        }
        Some(frames) => Ok(Arc::new(RenderImage::new(frames))),
        None => Ok(picture.to_image_data(renderer).map_err(Arc::new)?),
    }
}

/// The first `most` frames, without the ones that are broken, in the order of
/// colours GPUI draws in.
fn frames<'a>(decoder: impl AnimationDecoder<'a>, most: u64) -> Vec<Frame> {
    decoder
        .into_frames()
        .take(usize::try_from(most).unwrap_or(usize::MAX))
        .filter_map(ImageResult::ok)
        .map(|mut frame| {
            for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            frame
        })
        .collect()
}

#[cfg(test)]
mod tests;
