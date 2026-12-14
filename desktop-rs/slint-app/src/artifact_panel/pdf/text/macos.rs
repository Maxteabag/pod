//! PDFKit extraction on the search worker, with no AppKit view or file URL.
use std::ffi::{CStr, c_char, c_void};
use std::mem::transmute;

use super::MAX_TEXT;

type Object = *mut c_void;
type Selector = *const c_void;
#[cfg(target_arch = "aarch64")]
type ObjcBool = bool;
#[cfg(target_arch = "x86_64")]
type ObjcBool = i8;

const UTF8_ENCODING: usize = 4;

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    #[link_name = "OBJC_CLASS_$_NSData"]
    static NS_DATA: c_void;
}

#[link(name = "PDFKit", kind = "framework")]
unsafe extern "C" {
    #[link_name = "OBJC_CLASS_$_PDFDocument"]
    static PDF_DOCUMENT: c_void;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> Selector;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

// Call objc_msgSend using the selected method's ABI, including fixed
// argument types on arm64. Each caller supplies the exact method signature.
unsafe fn send<T>(object: Object, selector: &CStr) -> T {
    unsafe {
        let message: unsafe extern "C" fn(Object, Selector) -> T =
            transmute(objc_msgSend as unsafe extern "C" fn());
        message(object, sel_registerName(selector.as_ptr()))
    }
}

unsafe fn send_arg<A, T>(object: Object, selector: &CStr, arg: A) -> T {
    unsafe {
        let message: unsafe extern "C" fn(Object, Selector, A) -> T =
            transmute(objc_msgSend as unsafe extern "C" fn());
        message(object, sel_registerName(selector.as_ptr()), arg)
    }
}

struct Pool(*mut c_void);

impl Pool {
    fn new() -> Self {
        // SAFETY: the pool is used and drained on this worker thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: this is the innermost live pool on the same thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

struct Document(Object);

impl Drop for Document {
    fn drop(&mut self) {
        // SAFETY: the guard owns the reference returned by alloc/init.
        unsafe { send::<()>(self.0, c"release") };
    }
}

pub(super) fn extract(
    bytes: &[u8],
    count: usize,
    retired: &impl Fn() -> bool,
) -> Option<Vec<String>> {
    let _pool = Pool::new();
    // SAFETY: NSData copies the input slice and lives until the pool drains.
    let data = unsafe {
        let create: unsafe extern "C" fn(Object, Selector, *const u8, usize) -> Object =
            transmute(objc_msgSend as unsafe extern "C" fn());
        create(
            (&raw const NS_DATA).cast_mut(),
            sel_registerName(c"dataWithBytes:length:".as_ptr()),
            bytes.as_ptr(),
            bytes.len(),
        )
    };
    if data.is_null() || retired() {
        return None;
    }
    // SAFETY: initWithData: consumes the alloc reference and returns an
    // owned PDFDocument on success.
    let document: Object = unsafe {
        let allocated = send((&raw const PDF_DOCUMENT).cast_mut(), c"alloc");
        send_arg(allocated, c"initWithData:", data)
    };
    if document.is_null() {
        return None;
    }
    let document = Document(document);
    // SAFETY: these selectors query the live PDFDocument.
    unsafe {
        if send::<ObjcBool>(document.0, c"isLocked") as u8 != 0
            || send::<usize>(document.0, c"pageCount") < count
        {
            return None;
        }
    }
    let mut pages = Vec::with_capacity(count);
    let mut remaining = MAX_TEXT;
    for index in 0..count {
        if retired() {
            return None;
        }
        let _page_pool = Pool::new();
        // SAFETY: the index is within pageCount and the document and pool
        // remain live while borrowing the page string.
        let text = unsafe {
            let page: Object = send_arg(document.0, c"pageAtIndex:", index);
            if page.is_null() {
                return None;
            }
            let string: Object = send(page, c"string");
            if string.is_null() {
                String::new()
            } else {
                let len: usize = send_arg(string, c"lengthOfBytesUsingEncoding:", UTF8_ENCODING);
                remaining = remaining.checked_sub(len)?;
                let utf8: *const u8 = send(string, c"UTF8String");
                if utf8.is_null() {
                    return None;
                }
                let encoded = std::slice::from_raw_parts(utf8, len);
                std::str::from_utf8(encoded).ok()?.to_owned()
            }
        };
        pages.push(text);
    }
    pages
        .iter()
        .any(|page| !page.trim().is_empty())
        .then_some(pages)
}
