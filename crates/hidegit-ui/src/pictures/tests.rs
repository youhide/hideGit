//! Pictures that are what they say, and files that are not.

use gpui::TestAppContext;
use hidegit_app::contained::TRIPWIRE;
use hidegit_app::preview::Content;
use image::codecs::gif::GifEncoder;
use image::{DynamicImage, RgbaImage};

use super::*;
use crate::diff::DiffView;
use crate::{Model, sample};

fn read(cx: &TestAppContext, name: &str, bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    read_up_to(cx, name, bytes, MOST_PIXELS)
}

fn read_up_to(
    cx: &TestAppContext,
    name: &str,
    bytes: &[u8],
    most: u64,
) -> Result<Arc<RenderImage>, String> {
    let picture = image(Path::new(name), bytes).expect("named like a picture");
    let renderer = cx.read(App::svg_renderer);
    decode(&picture, renderer, most).map_err(|error| error.to_string())
}

fn gif(side: u32, frames: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    let frame = Frame::new(RgbaImage::new(side, side));
    GifEncoder::new(&mut bytes)
        .encode_frames(vec![frame; frames])
        .expect("written");
    bytes
}

#[gpui::test]
fn every_kind_of_picture_is_read(cx: &mut TestAppContext) {
    let small = DynamicImage::ImageRgb8(image::RgbImage::new(3, 2));
    for (name, format) in [
        ("a.png", image::ImageFormat::Png),
        ("a.JPG", image::ImageFormat::Jpeg),
        ("a.gif", image::ImageFormat::Gif),
        ("a.webp", image::ImageFormat::WebP),
        ("a.bmp", image::ImageFormat::Bmp),
        ("a.ico", image::ImageFormat::Ico),
        ("a.tiff", image::ImageFormat::Tiff),
    ] {
        let mut bytes = Cursor::new(Vec::new());
        // An icon is only ever written with an alpha channel.
        let picture = DynamicImage::ImageRgba8(small.to_rgba8());
        let picture = if name == "a.JPG" { &small } else { &picture };
        picture.write_to(&mut bytes, format).expect("written");
        let read = read(cx, name, bytes.get_ref()).unwrap_or_else(|why| panic!("{name}: {why}"));
        let size = read.size(0);
        assert_eq!((size.width.0, size.height.0), (3, 2), "{name}");
    }
}

#[gpui::test]
fn an_animation_keeps_its_frames_up_to_what_may_be_held(cx: &mut TestAppContext) {
    let frames = |most| {
        let read = read_up_to(cx, "a.gif", &gif(8, 6), most);
        read.expect("read").frame_count()
    };
    assert_eq!(frames(MOST_PIXELS), 6);
    assert_eq!(frames(4 * 8 * 8), 4);
}

#[gpui::test]
fn a_small_file_cannot_ask_for_a_huge_picture(cx: &mut TestAppContext) {
    // The size is in the header, and nothing after it is needed to say so.
    let mut bytes = Cursor::new(Vec::new());
    let small = DynamicImage::ImageRgba8(RgbaImage::new(1, 1));
    small
        .write_to(&mut bytes, image::ImageFormat::Bmp)
        .expect("written");
    let mut bytes = bytes.into_inner();
    bytes[18..22].copy_from_slice(&30_000_i32.to_le_bytes());
    bytes[22..26].copy_from_slice(&30_000_i32.to_le_bytes());
    let why = read(cx, "a.bmp", &bytes).expect_err("refused");
    assert!(why.contains("30000 by 30000"), "{why}");
}

#[gpui::test]
fn a_decoder_that_panics_leaves_the_window_and_the_other_version(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let mut state = sample::picture(false);
    let preview = state.app.repos[0].preview.as_mut().expect("a picture");
    if let Some(Content::Picture { new, .. }) = &mut preview.content {
        *new = Some(Arc::new(TRIPWIRE.as_bytes().to_vec()));
    }
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (_, cx) = cx.add_window_view(|_, cx| DiffView::new(model, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("picture-broken-1").is_some(), "it says so");
    assert!(cx.debug_bounds("picture-broken-0").is_none());
}
