//! Quartz renders into the Slint buffer on the preview worker.
use std::ffi::{c_int, c_void};
use std::ptr::null;

use super::{RenderedPdf, RenderedPdfPage, native_page_size, render_native_pages};

type Handle = *const c_void;
type Release = unsafe extern "C" fn(Handle);

#[repr(C)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
struct Size {
    width: f64,
    height: f64,
}

#[repr(C)]
struct Rect {
    origin: Point,
    size: Size,
}

#[repr(C)]
struct Transform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

const MEDIA_BOX: c_int = 0;
const CROP_BOX: c_int = 1;
// A big-endian 32-bit pixel with alpha last is R, G, B, A in memory.
const RGBA_PREMULTIPLIED: u32 = (4 << 12) | 1;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(allocator: Handle, bytes: *const u8, length: isize) -> Handle;
    fn CFRelease(value: Handle);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDataProviderCreateWithCFData(data: Handle) -> Handle;
    fn CGDataProviderRelease(provider: Handle);
    fn CGPDFDocumentCreateWithProvider(provider: Handle) -> Handle;
    fn CGPDFDocumentRelease(document: Handle);
    fn CGPDFDocumentIsUnlocked(document: Handle) -> bool;
    fn CGPDFDocumentGetNumberOfPages(document: Handle) -> usize;
    fn CGPDFDocumentGetPage(document: Handle, page_number: usize) -> Handle;
    fn CGPDFPageGetBoxRect(page: Handle, page_box: c_int) -> Rect;
    fn CGPDFPageGetRotationAngle(page: Handle) -> c_int;
    fn CGPDFPageGetDrawingTransform(
        page: Handle,
        page_box: c_int,
        dest: Rect,
        rotate: c_int,
        preserve_aspect_ratio: bool,
    ) -> Transform;
    fn CGRectIntersection(first: Rect, second: Rect) -> Rect;
    static kCGColorSpaceSRGB: Handle;
    fn CGColorSpaceCreateWithName(name: Handle) -> Handle;
    fn CGColorSpaceRelease(space: Handle);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: Handle,
        bitmap_info: u32,
    ) -> Handle;
    fn CGContextScaleCTM(context: Handle, sx: f64, sy: f64);
    fn CGContextConcatCTM(context: Handle, transform: Transform);
    fn CGContextClipToRect(context: Handle, rect: Rect);
    fn CGContextDrawPDFPage(context: Handle, page: Handle);
    fn CGContextRelease(context: Handle);
}

struct Owned {
    handle: Handle,
    release: Release,
}

impl Owned {
    // The caller transfers a Create-rule reference with its matching release function.
    unsafe fn new(handle: Handle, release: Release, error: &str) -> Result<Self, String> {
        if handle.is_null() {
            return Err(error.into());
        }
        Ok(Self { handle, release })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: this guard owns one reference to a non-null CF/CG object.
        unsafe { (self.release)(self.handle) };
    }
}

pub(super) fn render(
    bytes: &[u8],
    live: &impl Fn() -> bool,
    first: &mut impl FnMut(RenderedPdf),
) -> Result<RenderedPdf, String> {
    let length = isize::try_from(bytes.len()).map_err(|_| "PDF document is too large")?;
    // SAFETY: CFDataCreate copies the slice.
    let data = unsafe {
        Owned::new(
            CFDataCreate(null(), bytes.as_ptr(), length),
            CFRelease,
            "Could not allocate PDF data",
        )?
    };
    // SAFETY: data stays alive for the provider's lifetime.
    let provider = unsafe {
        Owned::new(
            CGDataProviderCreateWithCFData(data.handle),
            CGDataProviderRelease,
            "Could not create PDF data provider",
        )?
    };
    // SAFETY: the provider stays alive for the document's lifetime.
    let document = unsafe {
        Owned::new(
            CGPDFDocumentCreateWithProvider(provider.handle),
            CGPDFDocumentRelease,
            "CoreGraphics could not open the PDF document",
        )?
    };
    // SAFETY: the document guard owns the document throughout this call.
    let count = unsafe {
        if !CGPDFDocumentIsUnlocked(document.handle) {
            return Err("PDF document is locked".into());
        }
        CGPDFDocumentGetNumberOfPages(document.handle)
    };
    let count = i32::try_from(count).map_err(|_| "PDF page count is too large")?;
    render_native_pages(count, live, first, |number| render_page(&document, number))
}

fn render_page(document: &Owned, number: i32) -> Result<RenderedPdfPage, String> {
    // SAFETY: GetPage borrows a page for the lifetime of the live document.
    let page = unsafe { CGPDFDocumentGetPage(document.handle, number as usize) };
    if page.is_null() {
        return Err(format!("CoreGraphics could not open PDF page {number}"));
    }
    // SAFETY: the page and document are live. Use the same effective box as
    // GetDrawingTransform, including CropBox's default to MediaBox.
    let (crop, rotation) = unsafe {
        (
            CGRectIntersection(
                CGPDFPageGetBoxRect(page, CROP_BOX),
                CGPDFPageGetBoxRect(page, MEDIA_BOX),
            ),
            CGPDFPageGetRotationAngle(page),
        )
    };
    let (mut w, mut h) = (crop.size.width, crop.size.height);
    if rotation.rem_euclid(180) == 90 {
        std::mem::swap(&mut w, &mut h);
    }
    let (width, height) = native_page_size(w, h, 72.0)?;
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height);
    let rgba = pixels.make_mut_bytes();
    // An opaque white base keeps the resulting premultiplied RGBA pixels
    // valid for Slint's straight-alpha buffer.
    rgba.fill(255);
    let dest = Rect {
        origin: Point { x: 0.0, y: 0.0 },
        size: Size {
            width: w,
            height: h,
        },
    };
    // SAFETY: the bitmap uses width * height * 4 writable bytes. The
    // context and color space are released before the Slint buffer moves.
    unsafe {
        // Slint reads the buffer as sRGB. Device RGB would follow the display.
        let space = Owned::new(
            CGColorSpaceCreateWithName(kCGColorSpaceSRGB),
            CGColorSpaceRelease,
            "Could not create PDF color space",
        )?;
        let context = Owned::new(
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                width as usize,
                height as usize,
                8,
                width as usize * 4,
                space.handle,
                RGBA_PREMULTIPLIED,
            ),
            CGContextRelease,
            "Could not allocate PDF bitmap context",
        )?;
        // The drawing transform never enlarges a page: it would sit at its own
        // size in the middle of the bitmap. Place it 1:1 and scale the context.
        CGContextScaleCTM(context.handle, f64::from(width) / w, f64::from(height) / h);
        let transform = CGPDFPageGetDrawingTransform(page, CROP_BOX, dest, 0, true);
        CGContextConcatCTM(context.handle, transform);
        CGContextClipToRect(context.handle, crop);
        CGContextDrawPDFPage(context.handle, page);
    }
    Ok(RenderedPdfPage {
        number,
        pixels,
        width: width as f32,
        height: height as f32,
    })
}
