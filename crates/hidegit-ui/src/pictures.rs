//! Pictures out of a repository, decoded so that none of them can do more than
//! fail to be shown.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Asset, Bounds, Corners, DevicePixels, Global, Image, ImageCacheError, ImageFormat,
    IntoElement, ObjectFit, RenderImage, RenderOnce, SharedString, Size, SvgRenderer, Task, Window,
    canvas, div, point, prelude::*, size,
};
use hidegit_app::contained::contained;
use hidegit_app::i18n::Catalogue;
use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, Frame, ImageReader, ImageResult, Rgba, RgbaImage};

use crate::theme::{ActiveTheme, Theme};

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
        .child(Fitted {
            picture,
            at,
            broken: text.get("diff.picture.broken").to_owned(),
        })
}

/// The picture itself, once it is decoded, and at the most at its own size.
#[derive(IntoElement)]
struct Fitted {
    picture: Arc<Image>,
    at: usize,
    broken: String,
}

impl RenderOnce for Fitted {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let at = self.at;
        match window.use_asset::<Decoded>(&self.picture, cx) {
            Some(Ok(pixels)) => {
                let frame = frame_now(&pixels.data, at, window, cx);
                let paint = move |bounds, (), window: &mut Window, _: &mut App| {
                    pixels.paint(frame, bounds, window);
                };
                canvas(|_, _, _| (), paint)
                    .flex_1()
                    .self_stretch()
                    .into_any_element()
            }
            Some(Err(_)) => div()
                .debug_selector(|| format!("picture-broken-{at}"))
                .text_color(cx.theme().muted)
                .child(self.broken)
                .into_any_element(),
            None => div().into_any_element(),
        }
    }
}

/// The frame of an animation on screen, since when, and what waits for the next.
struct Playing {
    frame: usize,
    since: Instant,
    _next: Option<Task<()>>,
}

/// Which frame of an animation is due. The view is drawn again when the next one is, and
/// not at every frame of the screen until then.
fn frame_now(data: &RenderImage, at: usize, window: &mut Window, cx: &mut App) -> usize {
    let count = data.frame_count();
    if count < 2 {
        return 0;
    }
    let playing = window.use_keyed_state(("picture-frame", at), cx, |_, _| Playing {
        frame: 0,
        since: Instant::now(),
        _next: None,
    });
    let (mut frame, mut since) = {
        let playing = playing.read(cx);
        (playing.frame.min(count - 1), playing.since)
    };
    if cx.reduce_motion() || !window.is_window_active() {
        return frame;
    }
    let now = Instant::now();
    let lasts = Duration::from(data.delay(frame));
    let elapsed = now - since;
    if elapsed >= lasts {
        frame = (frame + 1) % count;
        // On time again after a pause, and not once through all that was missed.
        let late = elapsed - lasts;
        since = if late < lasts { now - late } else { now };
    }
    let left = Duration::from(data.delay(frame)).saturating_sub(now - since);
    let view = window.current_view();
    let next = cx.spawn(async move |cx| {
        cx.background_executor().timer(left).await;
        cx.update(|cx| cx.notify(view));
    });
    playing.update(cx, |playing, _| {
        *playing = Playing {
            frame,
            since,
            _next: Some(next),
        };
    });
    frame
}

/// The largest side a picture may have to get a margin, which makes it one that every
/// graphics card can hold. A larger one has more pixels than any screen, so it is always
/// drawn smaller than it is, and then nothing reaches beyond its edge.
const MOST_WITH_MARGIN: i32 = 8190;

/// A decoded picture, as GPUI wants its colours.
///
/// GPUI keeps pictures beside each other in one texture, with nothing between them. One
/// that is drawn larger than it is, as all are on a screen with two pixels to a point,
/// had some of its neighbour, or of nothing, in its last column and row. So its edge is
/// there twice, and the outer one is only ever mixed in.
#[derive(Debug)]
pub(crate) struct Pixels {
    data: Arc<RenderImage>,
    has_margin: bool,
}

impl Pixels {
    fn new(data: Arc<RenderImage>) -> Self {
        let frames = (0..data.frame_count())
            .map(|at| with_margin(&data, at))
            .collect::<Option<Vec<_>>>();
        match frames {
            Some(frames) => Self {
                data: Arc::new(RenderImage::new(frames)),
                has_margin: true,
            },
            None => Self {
                data,
                has_margin: false,
            },
        }
    }

    /// Without the margin.
    fn size(&self) -> Size<DevicePixels> {
        let margin = if self.has_margin { 2 } else { 0 };
        self.data.size(0).map(|side| DevicePixels(side.0 - margin))
    }

    fn paint(&self, frame: usize, room: Bounds<gpui::Pixels>, window: &mut Window) {
        let own = self.size();
        let shown = ObjectFit::ScaleDown.get_bounds(room, own);
        let mut whole = shown;
        if self.has_margin {
            let x = shown.size.width / own.width.0 as f32;
            let y = shown.size.height / own.height.0 as f32;
            whole.origin -= point(x, y);
            whole.size = whole.size + size(x * 2., y * 2.);
        }
        // What is outside of the first is not drawn: GPUI takes that part out of the
        // texture, by whole pixels of the picture.
        let drawn = window.paint_image(
            shown,
            whole,
            Corners::default(),
            self.data.clone(),
            frame,
            false,
        );
        if let Err(error) = drawn {
            tracing::warn!(%error, "a picture was not drawn");
        }
    }
}

/// The frame `at`, with its outermost pixels once more around it.
fn with_margin(data: &RenderImage, at: usize) -> Option<Frame> {
    let size = data.size(at);
    let sides = 1..=MOST_WITH_MARGIN;
    if !sides.contains(&size.width.0) || !sides.contains(&size.height.0) {
        return None;
    }
    let row = size.width.0 as usize * 4;
    let bytes = data.as_bytes(at)?;
    let mut outer = Vec::with_capacity((row + 8) * (size.height.0 as usize + 2));
    let mut add = |line: &[u8]| {
        outer.extend_from_slice(&line[..4]);
        outer.extend_from_slice(line);
        outer.extend_from_slice(&line[row - 4..]);
    };
    add(bytes.get(..row)?);
    bytes.chunks_exact(row).for_each(&mut add);
    add(bytes.get(bytes.len() - row..)?);
    let (width, height) = (size.width.0 as u32 + 2, size.height.0 as u32 + 2);
    let outer = RgbaImage::from_raw(width, height, outer)?;
    Some(Frame::from_parts(outer, 0, 0, data.delay(at)))
}

/// Gives back the memory of a picture that is not shown any more. GPUI keeps all it was
/// given until then, and a photograph takes 100 MB once it is decoded.
pub fn release(picture: &Arc<Image>, cx: &mut App) {
    // Fetching one that GPUI does not have would decode it.
    if !cx.default_global::<Asked>().0.remove(&picture.id()) {
        return;
    }
    if let Some(Ok(pixels)) = cx.fetch_asset::<Decoded>(picture) {
        cx.drop_image(pixels.data.clone(), None);
    }
    cx.remove_asset::<Decoded>(picture);
}

#[cfg(test)]
pub(crate) fn is_kept(picture: &Arc<Image>, cx: &App) -> bool {
    cx.has_asset::<Decoded>(picture)
}

/// The pictures that GPUI has, or is waiting for. It only says so itself in tests.
#[derive(Default)]
struct Asked(HashSet<u64>);

impl Global for Asked {}

/// What [`decode`] makes of a picture, kept by GPUI until [`release`].
///
/// GPUI has a decoder of its own that does the same, and a panic in it closes the
/// window.
enum Decoded {}

impl Asset for Decoded {
    type Source = Arc<Image>;
    type Output = Result<Arc<Pixels>, ImageCacheError>;

    fn load(
        picture: Arc<Image>,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        cx.default_global::<Asked>().0.insert(picture.id());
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
) -> Result<Arc<Pixels>, ImageCacheError> {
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
    let read = match moving {
        Some(frames) if frames.is_empty() => {
            return Err(ImageCacheError::Asset("it has no frame to show".into()));
        }
        Some(frames) => Arc::new(RenderImage::new(frames)),
        None => picture.to_image_data(renderer).map_err(Arc::new)?,
    };
    Ok(Arc::new(Pixels::new(read)))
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
