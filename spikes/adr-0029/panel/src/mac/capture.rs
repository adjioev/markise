//! Pictures: a snapshot's bitmap, and a picture of this app's own windows as they are on screen
//! (`CGWindowListCreateImage`, looked up at run time: deprecated, but it needs no permission for
//! an app's own windows). The page paints a colour the spike looks for, so where the page is on
//! screen can be checked against where the panel is.

use std::ffi::c_void;

use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB,
};

/// RGBA8, premultiplied, sRGB, top row first (from apps/markise-web-helper/src/mac/raster.rs).
pub fn rgba(image: &CGImage) -> Option<(usize, usize, Vec<u8>)> {
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if w == 0 || h == 0 {
        return None;
    }
    let mut bytes = vec![0u8; w * h * 4];
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageAlphaInfo::PremultipliedLast.0;
    let cx = unsafe { CGBitmapContextCreate(bytes.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info) }?;
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
    CGContext::draw_image(Some(&cx), rect, Some(image));
    drop(cx);
    Some((w, h, bytes))
}

type CreateImage = unsafe extern "C" fn(CGRect, u32, u32, u32) -> *mut CGImage;

unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

const ON_SCREEN_ABOVE_WINDOW: u32 = 1 << 1;
const INCLUDING_WINDOW: u32 = 1 << 3;
const BOUNDS_IGNORE_FRAMING: u32 = 1 << 0;
const NOMINAL_RESOLUTION: u32 = 1 << 4;

pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

impl Picture {
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let at = (y * self.width + x) * 4;
        [self.bytes[at], self.bytes[at + 1], self.bytes[at + 2], self.bytes[at + 3]]
    }

    /// The first and last x of the page's colour on row `y`.
    pub fn page_run_x(&self, y: usize) -> Option<(usize, usize)> {
        let hits: Vec<usize> = (0..self.width).filter(|&x| is_page(self.pixel(x, y))).collect();
        Some((*hits.first()?, *hits.last()?))
    }

    /// The first and last y of the page's colour in column `x`.
    pub fn page_run_y(&self, x: usize) -> Option<(usize, usize)> {
        let hits: Vec<usize> = (0..self.height).filter(|&y| is_page(self.pixel(x, y))).collect();
        Some((*hits.first()?, *hits.last()?))
    }
}

/// The fixture's background, rgb(255, 0, 255), allowing for colour management.
pub fn is_page(p: [u8; 4]) -> bool {
    p[0] > 200 && p[1] < 80 && p[2] > 200
}

fn create_image() -> Option<CreateImage> {
    let f = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr()) };
    (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, CreateImage>(f) })
}

/// What is on screen in `bounds` (global display coordinates, top left origin, points) at and above
/// window `number`: the editor's window and its child windows.
pub fn screen(bounds: CGRect, number: u32) -> Option<Picture> {
    let create = create_image()?;
    let options = ON_SCREEN_ABOVE_WINDOW | INCLUDING_WINDOW;
    let image = unsafe { create(bounds, options, number, BOUNDS_IGNORE_FRAMING | NOMINAL_RESOLUTION) };
    if image.is_null() {
        return None;
    }
    let out = rgba(unsafe { &*image });
    unsafe { CFRelease(image as *const c_void) };
    let (width, height, bytes) = out?;
    Some(Picture { width, height, bytes })
}
