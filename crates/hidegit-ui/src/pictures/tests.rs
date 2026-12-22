//! Pictures that are what they say, and files that are not.

use gpui::{HeadlessAppContext, NoopTextSystem, Render, TestAppContext};
use hidegit_app::contained::TRIPWIRE;
use hidegit_app::preview::Content;
use image::codecs::gif::GifEncoder;
use image::{DynamicImage, RgbaImage};

use super::*;
use crate::diff::DiffView;
use crate::{Model, sample};

fn read(cx: &TestAppContext, name: &str, bytes: &[u8]) -> Result<Arc<Pixels>, String> {
    read_up_to(cx, name, bytes, MOST_PIXELS)
}

fn read_up_to(
    cx: &TestAppContext,
    name: &str,
    bytes: &[u8],
    most: u64,
) -> Result<Arc<Pixels>, String> {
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
        let size = read.size();
        assert_eq!((size.width.0, size.height.0), (3, 2), "{name}");
    }
}

#[gpui::test]
fn an_animation_keeps_its_frames_up_to_what_may_be_held(cx: &mut TestAppContext) {
    let frames = |most| {
        let read = read_up_to(cx, "a.gif", &gif(8, 6), most);
        read.expect("read").data.frame_count()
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

#[gpui::test]
fn the_edge_of_a_picture_is_there_twice_and_is_not_counted(cx: &mut TestAppContext) {
    let mut bytes = Cursor::new(Vec::new());
    let picture = RgbaImage::from_fn(3, 2, |x, y| Rgba([x as u8, y as u8, 7, 255]));
    let picture = DynamicImage::ImageRgba8(picture);
    let written = picture.write_to(&mut bytes, image::ImageFormat::Png);
    written.expect("written");
    let read = read(cx, "a.png", bytes.get_ref()).expect("read");
    assert_eq!(read.size(), size(DevicePixels(3), DevicePixels(2)));
    // In the order GPUI draws in, which has blue first.
    let red: Vec<_> = read
        .data
        .as_bytes(0)
        .unwrap()
        .chunks(4)
        .map(|p| p[2])
        .collect();
    assert_eq!(red, [0, 0, 1, 2, 2].repeat(4));
    let green: Vec<_> = read
        .data
        .as_bytes(0)
        .unwrap()
        .chunks(20)
        .map(|row| row[1])
        .collect();
    assert_eq!(green, [0, 0, 1, 1]);
}

/// Pictures of one colour, one of them at its own size and one that has to shrink.
struct Shown(Vec<Arc<Image>>);

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let (text, theme) = (Catalogue::for_locale("en"), cx.theme());
        let pictures = self.0.iter().enumerate();
        let pictures = pictures.map(|(at, picture)| framed(picture.clone(), at, &text, theme));
        div().size_full().flex().children(pictures)
    }
}

/// With two pixels to a point, a faint line stood at the right of a small picture: the
/// last column had some of what is beside it in GPUI's texture.
#[test]
fn a_picture_ends_in_its_own_colour_on_every_side() {
    let Ok(Some(_)) = gpui_platform::current_headless_renderer() else {
        println!("there is nothing here to draw with");
        return;
    };
    let mut cx = HeadlessAppContext::with_platform(
        // Nothing is written here, and the platform's own wants the main thread on macOS.
        Arc::new(NoopTextSystem::new()),
        Arc::new(crate::icons::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(crate::init);
    let colours = [[255, 0, 0, 255], [0, 0, 255, 255]];
    let pictures = [64, 400].into_iter().zip(colours).map(|(side, colour)| {
        let mut bytes = Cursor::new(Vec::new());
        let picture = DynamicImage::ImageRgba8(RgbaImage::from_pixel(side, side, Rgba(colour)));
        let written = picture.write_to(&mut bytes, image::ImageFormat::Png);
        written.expect("written");
        image(Path::new("a.png"), bytes.get_ref()).expect("a picture")
    });
    let shown = Shown(pictures.collect());
    let window = cx
        .open_window(size(gpui::px(601.), gpui::px(301.)), |_, cx| {
            cx.new(|_| shown)
        })
        .expect("a window");
    cx.run_until_parked();
    let drawn = cx.capture_screenshot(window.into()).expect("drawn");

    for ((channel, colour), side) in [0, 2].into_iter().zip(colours).zip([Some(128), None]) {
        // Whatever leans to the colour is a pixel of the picture.
        let of_it = |p: &Rgba<u8>| i16::from(p[channel]) - i16::from(p[2 - channel]) > 60;
        let pixels: Vec<_> = drawn
            .enumerate_pixels()
            .filter(|(_, _, p)| of_it(p))
            .collect();
        let width = pixels.iter().map(|p| p.0).max().expect("it is there") + 1
            - pixels.iter().map(|p| p.0).min().unwrap();
        assert_eq!(pixels.len() % width as usize, 0, "it is a rectangle");
        if let Some(side) = side {
            assert_eq!(
                (width, pixels.len()),
                (side, (side * side) as usize),
                "its own size"
            );
        }
        for (x, y, pixel) in pixels {
            assert_eq!(pixel.0, colour, "at {x}, {y}");
        }
    }
}
