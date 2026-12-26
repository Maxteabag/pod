//! Local rasterization on the blocking pool. No network or UI access.
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::{MAX_INLINE_PDF_PAGES, PDF_PAGE_MAX_SIDE, RenderedPdf, RenderedPdfPage};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

const CANCELLED: &str = "PDF preview cancelled";

pub(in super::super) fn natural_page_number(path: &Path) -> usize {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit(['-', '_']).next())
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(usize::MAX)
}

pub(super) fn decode_image_buffer(
    bytes: &[u8],
    max_side: u32,
) -> Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, String> {
    let decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    Ok(pixel_buffer(decoded, max_side))
}

fn pixel_buffer(
    decoded: image::DynamicImage,
    max_side: u32,
) -> slint::SharedPixelBuffer<slint::Rgba8Pixel> {
    let decoded = if decoded.width().max(decoded.height()) > max_side {
        decoded.thumbnail(max_side, max_side)
    } else {
        decoded
    };
    let rgba = decoded.into_rgba8();
    slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    )
}

fn page_count(info: Option<Child>) -> Option<i32> {
    let output = info?.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pages:")
            && let Ok(n) = rest.trim().parse::<i32>()
            && n > 0
        {
            return Some(n);
        }
    }
    None
}

fn render_pdf_range(
    pdf_path: &Path,
    out_dir: &Path,
    first_page: i32,
    last_page: i32,
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("Could not prepare PDF workspace: {e}"))?;
    // Isolate each attempt. A renderer can leave output behind on error.
    let mut prefix = "ppm";
    let first = first_page.to_string();
    let last = last_page.to_string();
    let mut rendered_ok = false;
    let mut last_err = String::new();

    // 1. Poppler pdftoppm (fast, crisp, installed on Arch/Ubuntu/Homebrew)
    match std::process::Command::new("pdftoppm")
        .args(["-png", "-r", "150", "-f", &first, "-l", &last])
        .arg(pdf_path)
        .arg(out_dir.join(prefix))
        .output()
    {
        Ok(out) if out.status.success() => rendered_ok = true,
        Ok(out) => last_err = String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        Err(e) => last_err = e.to_string(),
    }

    // 2. Fallback: pdftocairo
    if !rendered_ok {
        prefix = "cairo";
        match std::process::Command::new("pdftocairo")
            .args(["-png", "-r", "150", "-f", &first, "-l", &last])
            .arg(pdf_path)
            .arg(out_dir.join(prefix))
            .output()
        {
            Ok(out) if out.status.success() => rendered_ok = true,
            Ok(out) if last_err.is_empty() => {
                last_err = String::from_utf8_lossy(&out.stderr).trim().to_owned()
            }
            _ => {}
        }
    }

    // 3. Fallback: Ghostscript
    if !rendered_ok {
        prefix = "gs";
        let gs_out = format!("-sOutputFile={}/gs-%04d.png", out_dir.display());
        match std::process::Command::new("gs")
            .args([
                "-q",
                "-dNOPAUSE",
                "-dBATCH",
                "-sDEVICE=png16m",
                "-r150",
                &format!("-dFirstPage={first}"),
                &format!("-dLastPage={last}"),
                &gs_out,
            ])
            .arg(pdf_path)
            .output()
        {
            Ok(out) if out.status.success() => rendered_ok = true,
            Ok(out) if last_err.is_empty() => {
                last_err = String::from_utf8_lossy(&out.stderr).trim().to_owned()
            }
            _ => {}
        }
    }

    if rendered_ok {
        let pngs = std::fs::read_dir(out_dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|e| e.path());
        if let Some(paths) = page_files(pngs, prefix, first_page, last_page) {
            return Ok(paths);
        }
    }
    let detail = if last_err.is_empty() {
        "No PDF renderer (pdftoppm/pdftocairo/gs) produced pages".to_owned()
    } else {
        last_err
    };
    Err(format!("Inline PDF preview unavailable: {detail}"))
}

// Match page numbers to the text extractor's indices. Ghostscript can
// number a requested subrange from one instead of its source page number.
fn page_files(
    paths: impl Iterator<Item = PathBuf>,
    prefix: &str,
    first: i32,
    last: i32,
) -> Option<Vec<PathBuf>> {
    let name = format!("{prefix}-");
    let mut files: Vec<_> = paths
        .filter(|p| {
            p.extension().is_some_and(|ext| ext == "png")
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&name))
        })
        .collect();
    files.sort_by_key(|p| natural_page_number(p));
    let start = natural_page_number(files.first()?);
    if (start != first as usize && !(prefix == "gs" && start == 1))
        || files.len() > (last - first + 1) as usize
        || files
            .iter()
            .enumerate()
            .any(|(n, p)| natural_page_number(p) != start + n)
    {
        return None;
    }
    Some(files)
}

pub(in super::super) fn decode_pdf_pngs(
    pngs: &[PathBuf],
    first_page_number: i32,
) -> Result<Vec<RenderedPdfPage>, String> {
    if pngs.is_empty() {
        return Ok(Vec::new());
    }
    if pngs.len() == 1 {
        let png_bytes = std::fs::read(&pngs[0]).map_err(|e| e.to_string())?;
        let pixels = decode_image_buffer(&png_bytes, PDF_PAGE_MAX_SIDE)?;
        let width = pixels.width() as f32;
        let height = pixels.height() as f32;
        return Ok(vec![RenderedPdfPage {
            number: first_page_number,
            pixels,
            width,
            height,
        }]);
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, 4)
        .min(pngs.len());
    let chunk_size = pngs.len().div_ceil(workers);
    let mut results: Vec<Result<RenderedPdfPage, String>> = Vec::with_capacity(pngs.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = pngs
            .chunks(chunk_size)
            .enumerate()
            .map(|(chunk_idx, chunk)| {
                let start_page = first_page_number + (chunk_idx * chunk_size) as i32;
                scope.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for (offset, png_path) in chunk.iter().enumerate() {
                        let page = std::fs::read(png_path)
                            .map_err(|e| e.to_string())
                            .and_then(|bytes| decode_image_buffer(&bytes, PDF_PAGE_MAX_SIDE))
                            .map(|pixels| {
                                let width = pixels.width() as f32;
                                let height = pixels.height() as f32;
                                RenderedPdfPage {
                                    number: start_page + offset as i32,
                                    pixels,
                                    width,
                                    height,
                                }
                            });
                        local.push(page);
                    }
                    local
                })
            })
            .collect();
        for handle in handles {
            match handle.join() {
                Ok(chunk_pages) => results.extend(chunk_pages),
                Err(_) => results.push(Err("PDF page decoder thread failed".into())),
            }
        }
    });
    results.into_iter().collect()
}

// pdftoppm without an output prefix writes consecutive binary P6 images.
// Accept its exact header, consuming only the final newline (RGB bytes can
// themselves be whitespace). Other variants go through the PNG fallback.
fn read_page(input: &mut impl BufRead, number: i32) -> Option<RenderedPdfPage> {
    let mut header = String::new();
    let mut limited = Read::by_ref(input).take(80);
    limited.read_line(&mut header).ok()?;
    if header != "P6\n" {
        return None;
    }
    header.clear();
    limited.read_line(&mut header).ok()?;
    let (w, h) = header.strip_suffix('\n')?.split_once(' ')?;
    let width = w.parse::<u32>().ok()?;
    let height = h.parse::<u32>().ok()?;
    header.clear();
    limited.read_line(&mut header).ok()?;
    if header != "255\n" || width == 0 || height == 0 {
        return None;
    }
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(3)?;
    // Don't allocate a poster-sized RGB frame just to try the fast path.
    if len > 64 * 1024 * 1024 {
        return None;
    }
    let pixels = if width.max(height) <= PDF_PAGE_MAX_SIDE {
        // Expand RGB directly into Slint storage. A letter page no longer
        // needs separate full-sized RGB and RGBA scratch images.
        let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(width, height);
        let mut rgb = [0; 3 * 4096];
        for out in pixels.make_mut_bytes().chunks_mut(4 * 4096) {
            let input_bytes = &mut rgb[..out.len() / 4 * 3];
            input.read_exact(input_bytes).ok()?;
            for (src, dst) in input_bytes
                .as_chunks::<3>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<4>().0)
            {
                dst[..3].copy_from_slice(src);
                dst[3] = 255;
            }
        }
        pixels
    } else {
        let mut data = vec![0; len];
        input.read_exact(&mut data).ok()?;
        let rgb = image::RgbImage::from_raw(width, height, data)?;
        pixel_buffer(image::DynamicImage::ImageRgb8(rgb), PDF_PAGE_MAX_SIDE)
    };
    Some(RenderedPdfPage {
        number,
        width: pixels.width() as f32,
        height: pixels.height() as f32,
        pixels,
    })
}

fn preview(pages: Vec<RenderedPdfPage>, count: Option<i32>) -> RenderedPdf {
    let len = pages.len() as i32;
    let total_pages = count.unwrap_or(len).max(len);
    RenderedPdf {
        pages,
        total_pages,
        truncated: len < total_pages,
    }
}

fn read_pages(
    input: &mut impl BufRead,
    count: Option<i32>,
    live: &impl Fn() -> bool,
    first: &mut impl FnMut(RenderedPdf),
) -> Option<RenderedPdf> {
    let mut pages = Vec::new();
    while pages.len() < MAX_INLINE_PDF_PAGES {
        if !live() {
            return None;
        }
        if input.fill_buf().ok()?.is_empty() {
            break;
        }
        let page = read_page(input, pages.len() as i32 + 1)?;
        pages.push(page);
        if pages.len() == 1 && count != Some(1) && live() {
            first(preview(pages.clone(), count));
        }
    }
    if pages.is_empty()
        || count.is_some_and(|n| pages.len() < (n as usize).min(MAX_INLINE_PDF_PAGES))
    {
        return None;
    }
    Some(preview(pages, count))
}

pub(super) fn private_dir(prefix: &str) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

pub(super) fn render_pdf_pages_progressive(
    bytes: &[u8],
    cached_path: Option<&Path>,
    live: impl Fn() -> bool,
    mut first: impl FnMut(RenderedPdf),
) -> Result<RenderedPdf, String> {
    if !bytes.starts_with(b"%PDF") {
        return Err("File is not a valid PDF document.".into());
    }
    if !live() {
        return Err(CANCELLED.into());
    }
    let mut sent = false;
    let mut first_once = |page| {
        if !sent {
            sent = true;
            first(page);
        }
    };
    #[cfg(any(target_os = "macos", windows))]
    {
        #[cfg(target_os = "macos")]
        use macos as native;
        #[cfg(windows)]
        use windows as native;

        let native_error = match native::render(bytes, &live, &mut first_once) {
            Ok(pdf) => return Ok(pdf),
            Err(_) if !live() => return Err(CANCELLED.into()),
            Err(error) => error,
        };
        render_external(bytes, cached_path, &live, &mut first_once).map_err(|fallback| {
            if live() {
                let fallback = fallback
                    .strip_prefix("Inline PDF preview unavailable: ")
                    .unwrap_or(&fallback);
                format!("Inline PDF preview unavailable: {native_error} ({fallback})")
            } else {
                CANCELLED.into()
            }
        })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    render_external(bytes, cached_path, &live, &mut first_once)
}

#[cfg(any(target_os = "macos", windows, test))]
fn native_page_size(width: f64, height: f64, units_per_inch: f64) -> Result<(u32, u32), String> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err("Invalid PDF page dimensions".into());
    }
    let scale = (150.0 / units_per_inch).min(f64::from(PDF_PAGE_MAX_SIDE) / width.max(height));
    Ok((
        (width * scale)
            .round()
            .clamp(1.0, f64::from(PDF_PAGE_MAX_SIDE)) as u32,
        (height * scale)
            .round()
            .clamp(1.0, f64::from(PDF_PAGE_MAX_SIDE)) as u32,
    ))
}

#[cfg(any(target_os = "macos", windows, test))]
fn render_native_pages(
    count: i32,
    live: &impl Fn() -> bool,
    first: &mut impl FnMut(RenderedPdf),
    mut render_page: impl FnMut(i32) -> Result<RenderedPdfPage, String>,
) -> Result<RenderedPdf, String> {
    if count <= 0 {
        return Err("PDF document contains no pages".into());
    }
    let last = count.min(MAX_INLINE_PDF_PAGES as i32);
    let mut pages = Vec::with_capacity(last as usize);
    for number in 1..=last {
        if !live() {
            return Err(CANCELLED.into());
        }
        let page = render_page(number)?;
        if !live() {
            return Err(CANCELLED.into());
        }
        pages.push(page);
        if number == 1 && last > 1 {
            first(preview(pages.clone(), Some(count)));
        }
    }
    Ok(preview(pages, Some(count)))
}

fn render_external(
    bytes: &[u8],
    cached_path: Option<&Path>,
    live: &impl Fn() -> bool,
    first: &mut impl FnMut(RenderedPdf),
) -> Result<RenderedPdf, String> {
    let workspace = || {
        private_dir("clarp-pdf-render-")
            .map_err(|e| format!("Could not prepare PDF workspace: {e}"))
    };
    let input;
    let path;
    let pdf_path = match cached_path {
        Some(path) if path.is_file() => path,
        _ => {
            input = workspace()?;
            path = input.path().join("input.pdf");
            std::fs::write(&path, bytes).map_err(|e| format!("Could not write PDF buffer: {e}"))?;
            path.as_path()
        }
    };
    if !live() {
        return Err(CANCELLED.into());
    }
    // Count in parallel with rasterization. Only page one needs to be ready
    // before posting the preview, even when the document has hundreds of pages.
    let info = Command::new("pdfinfo")
        .arg(pdf_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok();
    let stream = Command::new("pdftoppm")
        .args([
            "-r",
            "150",
            "-f",
            "1",
            "-l",
            &MAX_INLINE_PDF_PAGES.to_string(),
        ])
        .arg(pdf_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let count = page_count(info);
    if let Ok(mut child) = stream {
        let result = child
            .stdout
            .take()
            .and_then(|out| read_pages(&mut BufReader::new(out), count, live, first));
        // Dropping the pipe also unblocks a writer ahead of us. Always reap it.
        if result.is_none() {
            let _ = child.kill();
        }
        if child.wait().is_ok_and(|status| status.success())
            && let Some(pdf) = result
        {
            return Ok(pdf);
        }
    }
    if !live() {
        return Err(CANCELLED.into());
    }
    let work = workspace()?;
    let pngs = render_pdf_range(pdf_path, &work.path().join("p1"), 1, 1)?;
    if !live() {
        return Err(CANCELLED.into());
    }
    let mut pages = decode_pdf_pngs(&pngs, 1)?;
    let last = count
        .unwrap_or(MAX_INLINE_PDF_PAGES as i32)
        .min(MAX_INLINE_PDF_PAGES as i32);
    if last > 1 && live() {
        first(preview(pages.clone(), count));
    }
    // Keep cancellation responsive even on systems with only a PNG renderer.
    for start in (2..=last).step_by(4) {
        if !live() {
            return Err(CANCELLED.into());
        }
        let end = (start + 3).min(last);
        match render_pdf_range(pdf_path, &work.path().join(start.to_string()), start, end) {
            Ok(paths) => {
                if !live() {
                    return Err(CANCELLED.into());
                }
                pages.extend(decode_pdf_pngs(&paths, start)?);
                if paths.len() < (end - start + 1) as usize {
                    break;
                }
            }
            Err(_) if count.is_none() => break,
            Err(err) => return Err(err),
        }
    }
    Ok(preview(pages, count))
}

#[cfg(all(test, any(target_os = "macos", windows)))]
pub(super) fn native_test_pdf() -> Vec<u8> {
    use std::io::Write;

    let stream = "1 0 0 rg 12 24 24 96 re f\nBT /F1 5 Tf 14 40 Td (Native PDF) Tj ET\n";
    let contents = format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 6 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 144] /CropBox [12 24 60 120] /Rotate 90 /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        &contents,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] >>",
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 {}\n0000000000 65535 f ", offsets.len() + 1).unwrap();
    for offset in &offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        offsets.len() + 1
    )
    .unwrap();
    pdf
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn png_fallback_keeps_only_a_contiguous_run_from_the_successful_renderer() {
        let select = |names: &[&str], prefix: &str| {
            page_files(names.iter().map(PathBuf::from), prefix, 3, 5)
        };
        let files = select(
            &["ppm-3.png", "gs-0002.png", "gs-0001.png", "cairo-4.png"],
            "gs",
        )
        .unwrap();
        assert_eq!(
            files,
            [PathBuf::from("gs-0001.png"), PathBuf::from("gs-0002.png")]
        );
        assert!(select(&["ppm-3.png", "ppm-5.png"], "ppm").is_none());
        assert!(select(&["ppm-3.png", "ppm-03.png"], "ppm").is_none());
        assert!(select(&["cairo-01.png"], "cairo").is_none());
        assert!(select(&["ppm-3.png", "ppm-04.png"], "cairo").is_none());
        assert!(select(&["cairo-3.png", "cairo-04.png"], "cairo").is_some());
    }

    const PAGE: &[u8] = b"P6\n2 1\n255\n\x0a\x20\x09\xff\x00\x01";

    #[test]
    fn native_pixels_use_dpi_and_limit_the_long_side() {
        assert_eq!(native_page_size(612.0, 792.0, 72.0).unwrap(), (1275, 1650));
        assert_eq!(native_page_size(816.0, 1056.0, 96.0).unwrap(), (1275, 1650));
        assert_eq!(
            native_page_size(4000.0, 2000.0, 72.0).unwrap(),
            (2048, 1024)
        );
        assert!(native_page_size(f64::NAN, 792.0, 72.0).is_err());
    }

    #[test]
    fn native_pages_publish_first_and_stop_before_rendering_the_next() {
        let live = Cell::new(true);
        let count = MAX_INLINE_PDF_PAGES as i32 + 2;
        let result = render_native_pages(
            count,
            &|| live.get(),
            &mut |first| {
                assert_eq!(first.total_pages, count);
                assert_eq!(first.pages[0].number, 1);
                live.set(false);
            },
            |number| {
                assert_eq!(number, 1);
                let mut input = PAGE;
                Ok(read_page(&mut input, number).unwrap())
            },
        );
        assert_eq!(result.err().as_deref(), Some(CANCELLED));
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn native_renderer_rotates_and_crops_without_external_tools() {
        #[cfg(target_os = "macos")]
        use super::macos as native;
        #[cfg(windows)]
        use super::windows as native;

        let mut first_seen = false;
        let result = native::render(&super::native_test_pdf(), &|| true, &mut |first| {
            first_seen = true;
            assert_eq!(first.total_pages, 2);
            assert_eq!(first.pages.len(), 1);
        })
        .unwrap();
        assert!(first_seen);
        assert_eq!(result.pages.len(), 2);
        let page = &result.pages[0];
        assert_eq!(
            (page.number, page.pixels.width(), page.pixels.height()),
            (1, 200, 100)
        );
        let bytes = page.pixels.as_bytes();
        let top = (25 * 200 + 100) * 4;
        let bottom = (75 * 200 + 100) * 4;
        let [r, g, b, a] = bytes[top..top + 4] else {
            unreachable!()
        };
        assert!(
            r > 220 && g < 30 && b < 30 && a == 255,
            "the red half is {:?}",
            (r, g, b, a)
        );
        assert_eq!(&bytes[bottom..bottom + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn streaming_preserves_binary_whitespace_geometry_and_order() {
        let bytes = PAGE.repeat(2);
        let mut input = &bytes[..];
        let mut seen = 0;
        let pdf = read_pages(&mut input, Some(2), &|| true, &mut |first| {
            seen += 1;
            assert_eq!(first.total_pages, 2);
            assert_eq!(first.pages.len(), 1);
        })
        .unwrap();
        assert_eq!(seen, 1);
        assert_eq!(pdf.pages.len(), 2);
        assert!(!pdf.truncated);
        for (idx, page) in pdf.pages.iter().enumerate() {
            assert_eq!((page.width, page.height), (2., 1.));
            assert_eq!(page.number as usize, idx + 1);
            assert_eq!(page.pixels.as_bytes(), &[10, 32, 9, 255, 255, 0, 1, 255]);
        }
    }

    #[test]
    fn known_count_caps_output_and_unknown_count_uses_actual_frames() {
        let bytes = PAGE.repeat(MAX_INLINE_PDF_PAGES + 1);
        let mut input = &bytes[..];
        let expected = MAX_INLINE_PDF_PAGES as i32 + 1;
        let capped = read_pages(&mut input, Some(expected), &|| true, &mut |_| {}).unwrap();
        assert_eq!(capped.total_pages, expected);
        assert!(capped.truncated);
        assert_eq!(capped.pages.len(), MAX_INLINE_PDF_PAGES);
        assert_eq!(input, PAGE);
        let last = read_pages(&mut input, None, &|| true, &mut |_| {}).unwrap();
        assert_eq!(last.total_pages, 1);
        assert!(!last.truncated);
    }

    #[test]
    fn cancelled_preview_does_not_read_another_page() {
        let bytes = PAGE.repeat(40);
        let mut input = &bytes[..];
        let live = Cell::new(true);
        assert!(
            read_pages(&mut input, Some(40), &|| live.get(), &mut |_| live
                .set(false))
            .is_none()
        );
        assert_eq!(input.len(), PAGE.len() * 39);
    }

    #[test]
    fn short_or_unsupported_stream_requires_fallback() {
        for data in [
            b"P6\n0 1\n255\n" as &[u8],
            b"P6\n4294967295 4294967295\n255\n",
            b"P6\n2 1\n65535\n",
            b"P6\n2 1\n255\nabc",
            b"bad",
            PAGE,
        ] {
            assert!(read_pages(&mut &data[..], Some(2), &|| true, &mut |_| {}).is_none());
        }
    }
}
