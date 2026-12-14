//! Windows.Data.Pdf renders the original bytes without a temporary file.
use std::time::Duration;

use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Graphics::Imaging::BitmapEncoder;
use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
use windows::UI::Color;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::Interface;
use windows_future::{AsyncStatus, IAsyncInfo};

use super::{
    CANCELLED, PDF_PAGE_MAX_SIDE, RenderedPdf, RenderedPdfPage, decode_image_buffer,
    native_page_size, render_native_pages,
};

struct Apartment(bool);

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        // SAFETY: each successful initialization is balanced on this worker;
        // RPC_E_CHANGED_MODE means the thread already has an apartment.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self(true)),
            Err(error) if error.code() == RPC_E_CHANGED_MODE => Ok(Self(false)),
            Err(error) => Err(error),
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: this guard is local to the initializing worker.
            unsafe { RoUninitialize() };
        }
    }
}

// WinRT uses its own worker for I/O and rendering. Polling its async state
// lets a retired preview cancel an in-flight operation without waiting for it.
fn wait(operation: &impl Interface, live: &impl Fn() -> bool) -> Result<(), String> {
    let info = operation.cast::<IAsyncInfo>().map_err(detail)?;
    loop {
        if !live() {
            let _ = info.Cancel();
            return Err(CANCELLED.into());
        }
        if info.Status().map_err(detail)? != AsyncStatus::Started {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn detail(error: windows::core::Error) -> String {
    format!("Windows PDF renderer: {error}")
}

pub(super) fn render(
    bytes: &[u8],
    live: &impl Fn() -> bool,
    first: &mut impl FnMut(RenderedPdf),
) -> Result<RenderedPdf, String> {
    let input_len = u32::try_from(bytes.len()).map_err(|_| "PDF document is too large")?;
    let _apartment = Apartment::enter().map_err(detail)?;
    let input = InMemoryRandomAccessStream::new().map_err(detail)?;
    let output = input.GetOutputStreamAt(0).map_err(detail)?;
    {
        let writer = DataWriter::CreateDataWriter(&output).map_err(detail)?;
        writer.WriteBytes(bytes).map_err(detail)?;
        let writing = writer.StoreAsync().map_err(detail)?;
        wait(&writing, live)?;
        if writing.GetResults().map_err(detail)? != input_len {
            return Err("Incomplete Windows PDF stream write".into());
        }
        writer.DetachStream().map_err(detail)?;
    }
    input.Seek(0).map_err(detail)?;
    let loading = PdfDocument::LoadFromStreamAsync(&input).map_err(detail)?;
    wait(&loading, live)?;
    let document = loading.GetResults().map_err(detail)?;
    let count = i32::try_from(document.PageCount().map_err(detail)?)
        .map_err(|_| "PDF page count is too large")?;
    let png_encoder = BitmapEncoder::PngEncoderId().map_err(detail)?;
    render_native_pages(count, live, first, |number| {
        let page = document.GetPage((number - 1) as u32).map_err(detail)?;
        let size = page.Size().map_err(detail)?;
        // Size already reflects the crop and rotation and is expressed in
        // Windows device-independent pixels (96 per inch).
        let (width, height) =
            native_page_size(f64::from(size.Width), f64::from(size.Height), 96.0)?;
        let options = PdfPageRenderOptions::new().map_err(detail)?;
        options.SetDestinationWidth(width).map_err(detail)?;
        options.SetDestinationHeight(height).map_err(detail)?;
        options.SetBitmapEncoderId(png_encoder).map_err(detail)?;
        options
            .SetBackgroundColor(Color {
                A: 255,
                R: 255,
                G: 255,
                B: 255,
            })
            .map_err(detail)?;
        options.SetIsIgnoringHighContrast(true).map_err(detail)?;

        let image = InMemoryRandomAccessStream::new().map_err(detail)?;
        let rendering = page
            .RenderWithOptionsToStreamAsync(&image, &options)
            .map_err(detail)?;
        wait(&rendering, live)?;
        rendering.GetResults().map_err(detail)?;
        page.Close().map_err(detail)?;

        let size = u32::try_from(image.Size().map_err(detail)?)
            .map_err(|_| "Windows PDF raster is too large")?;
        let png = image.GetInputStreamAt(0).map_err(detail)?;
        let reader = DataReader::CreateDataReader(&png).map_err(detail)?;
        let reading = reader.LoadAsync(size).map_err(detail)?;
        wait(&reading, live)?;
        if reading.GetResults().map_err(detail)? != size {
            return Err("Incomplete Windows PDF raster".into());
        }
        let mut bytes = vec![0; size as usize];
        reader.ReadBytes(&mut bytes).map_err(detail)?;
        let pixels = decode_image_buffer(&bytes, PDF_PAGE_MAX_SIDE)?;
        Ok(RenderedPdfPage {
            number,
            width: pixels.width() as f32,
            height: pixels.height() as f32,
            pixels,
        })
    })
}
