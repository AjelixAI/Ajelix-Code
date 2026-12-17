//! Native offline PDF reading for `read_file`.
//!
//! Two-tier strategy so the model gets fast, token-efficient text for digital
//! PDFs and crisp rendered page PNGs for scanned/visual PDFs — 100% pure Rust,
//! offline, zero external binaries:
//!
//! 1. **Digital PDFs (`visual == false`)**: extract per-page text with
//!    `pdf-extract`. If the requested pages have meaningful text, return clean
//!    markdown with `## Page N` headers (up to `MAX_TEXT_PAGES_PER_CALL`).
//! 2. **Scanned / visual PDFs (automatic fallback or `visual == true`)**:
//!    rasterize the requested pages to PNG with `hayro` and attach them via
//!    `ToolResult::with_content_parts` so vision models can inspect scans,
//!    charts, forms, and layouts directly (up to `MAX_VISUAL_PAGES_PER_CALL`).

use ajelix_agent::message::AgentContentPart;
use ajelix_agent::tools::ToolResult;
use base64::Engine as _;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::collections::BTreeSet;

/// Maximum pages returned per `read_file` call in text-extraction mode.
pub const MAX_TEXT_PAGES_PER_CALL: usize = 15;

/// Maximum pages rendered as PNG per `read_file` call in visual mode.
pub const MAX_VISUAL_PAGES_PER_CALL: usize = 5;

/// Maximum UTF-8 bytes returned from a single text-extraction call.
const MAX_TEXT_OUTPUT_BYTES: usize = 120_000;

/// Maximum combined raw PNG bytes across all rendered pages in one call.
const MAX_TOTAL_PNG_BYTES: usize = 12 * 1024 * 1024;

/// Longest rendered pixel dimension (keeps 8pt invoice/table text legible while
/// preventing huge PNG payloads on oversized CAD/poster sheets).
const MAX_RENDER_DIMENSION_PX: f32 = 1600.0;

/// Default PDF raster scale (~126 DPI on 72-pt PDF units).
const DEFAULT_RENDER_SCALE: f32 = 1.75;

/// Minimum non-whitespace characters per page (on average) to treat a PDF as
/// having a usable digital text layer instead of falling back to visual render.
const MIN_AVG_TEXT_CHARS_PER_PAGE: usize = 25;

/// Minimum non-whitespace characters on any single page to consider the text
/// layer usable even if other pages in the range are sparse/cover pages.
const MIN_SINGLE_PAGE_TEXT_CHARS: usize = 40;

/// Read a PDF byte buffer into a `ToolResult` (text or rendered page images).
///
/// CPU-bound; callers should invoke this via `tokio::task::spawn_blocking`.
pub fn read_pdf_bytes(
    path: &str,
    bytes: Vec<u8>,
    pages_spec: Option<&str>,
    force_visual: bool,
) -> Result<ToolResult, String> {
    if !looks_like_pdf(&bytes) {
        return Err(format!("{path} does not appear to be a valid PDF file"));
    }

    if !force_visual {
        if let Some(result) = try_extract_text(path, &bytes, pages_spec)? {
            return Ok(result);
        }
    }

    render_visual_pages(path, bytes, pages_spec, force_visual)
}

/// Quick header check (`%PDF-` within the first 1024 bytes per PDF spec).
fn looks_like_pdf(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|w| w == b"%PDF-")
}

/// Parse a 1-based page specification like `"1-5"`, `"1,3,7"`, or `"2-4, 8-10"`.
///
/// When `spec` is `None` or blank, returns `1..=min(total_pages, max_pages)`.
pub fn parse_page_range(
    spec: Option<&str>,
    total_pages: usize,
    max_pages: usize,
) -> Result<Vec<usize>, String> {
    if total_pages == 0 {
        return Err("PDF contains 0 pages".to_owned());
    }

    let trimmed = spec.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        let end = total_pages.min(max_pages);
        return Ok((1..=end).collect());
    }

    let mut pages = BTreeSet::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = token.split_once('-') {
            let start: usize = start_s.trim().parse().map_err(|_| {
                format!("invalid page range '{token}' (expected e.g. '1-5' or '1,3,7')")
            })?;
            let end: usize = end_s.trim().parse().map_err(|_| {
                format!("invalid page range '{token}' (expected e.g. '1-5' or '1,3,7')")
            })?;
            if start == 0 || end == 0 || start > end {
                return Err(format!(
                    "invalid page range '{token}': pages are 1-based and start must be <= end"
                ));
            }
            if start > total_pages {
                return Err(format!(
                    "page {start} is out of range (PDF has {total_pages} page{})",
                    if total_pages == 1 { "" } else { "s" }
                ));
            }
            let clamped_end = end.min(total_pages);
            for p in start..=clamped_end {
                pages.insert(p);
                if pages.len() > max_pages {
                    return Err(format!(
                        "requested more than {max_pages} pages in one call (PDF has {total_pages} pages); read in smaller chunks such as pages=\"1-{max_pages}\""
                    ));
                }
            }
        } else {
            let p: usize = token.parse().map_err(|_| {
                format!("invalid page number '{token}' (expected e.g. '1-5' or '1,3,7')")
            })?;
            if p == 0 || p > total_pages {
                return Err(format!(
                    "page {p} is out of range (PDF has {total_pages} page{})",
                    if total_pages == 1 { "" } else { "s" }
                ));
            }
            pages.insert(p);
            if pages.len() > max_pages {
                return Err(format!(
                    "requested more than {max_pages} pages in one call (PDF has {total_pages} pages); read in smaller chunks such as pages=\"1-{max_pages}\""
                ));
            }
        }
    }

    if pages.is_empty() {
        return Err(format!(
            "empty page specification '{trimmed}' (expected e.g. '1-5' or '1,3,7')"
        ));
    }

    Ok(pages.into_iter().collect())
}

/// Format a sorted slice of 1-based page numbers compactly (e.g. `1-5`, `1, 3-4, 7`).
fn format_page_list(pages: &[usize]) -> String {
    if pages.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut start = pages[0];
    let mut prev = pages[0];
    for &p in &pages[1..] {
        if p == prev + 1 {
            prev = p;
        } else {
            if start == prev {
                parts.push(start.to_string());
            } else {
                parts.push(format!("{start}-{prev}"));
            }
            start = p;
            prev = p;
        }
    }
    if start == prev {
        parts.push(start.to_string());
    } else {
        parts.push(format!("{start}-{prev}"));
    }
    parts.join(", ")
}

/// Attempt fast pure-Rust text extraction. Returns:
/// - `Ok(Some(ToolResult))` when a usable digital text layer was extracted.
/// - `Ok(None)` when the PDF appears scanned/image-only or `pdf-extract` failed
///   (caller should fall back to visual page rendering).
/// - `Err(msg)` when the caller passed an invalid `pages` range.
fn try_extract_text(
    path: &str,
    bytes: &[u8],
    pages_spec: Option<&str>,
) -> Result<Option<ToolResult>, String> {
    let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem_by_pages(bytes)
    }));

    let all_pages = match extracted {
        Ok(Ok(pages)) if !pages.is_empty() => pages,
        _ => return Ok(None),
    };

    let total_pages = all_pages.len();
    let selected = parse_page_range(pages_spec, total_pages, MAX_TEXT_PAGES_PER_CALL)?;

    let mut total_non_ws = 0usize;
    let mut max_page_non_ws = 0usize;
    for &page_num in &selected {
        let count = all_pages[page_num - 1]
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();
        total_non_ws += count;
        if count > max_page_non_ws {
            max_page_non_ws = count;
        }
    }

    let avg_non_ws = total_non_ws / selected.len().max(1);
    if avg_non_ws < MIN_AVG_TEXT_CHARS_PER_PAGE && max_page_non_ws < MIN_SINGLE_PAGE_TEXT_CHARS {
        // Likely a scanned / image-only PDF — fall back to visual rendering.
        return Ok(None);
    }

    let mut out = String::new();
    let page_summary = format_page_list(&selected);
    out.push_str(&format!(
        "PDF: {path} (pages {page_summary} of {total_pages}, text extracted)\n"
    ));

    let mut included_pages = Vec::new();
    let mut truncated = false;

    for &page_num in &selected {
        let raw = all_pages[page_num - 1].trim();
        let non_ws = raw.chars().filter(|c| !c.is_whitespace()).count();
        let section = if non_ws < 20 {
            format!(
                "\n## Page {page_num}\n[page {page_num} has little or no extractable text — re-read with pages=\"{page_num}\" and visual=true to inspect scanned/graphical content]\n"
            )
        } else {
            format!("\n## Page {page_num}\n{raw}\n")
        };

        if out.len() + section.len() > MAX_TEXT_OUTPUT_BYTES && !included_pages.is_empty() {
            truncated = true;
            break;
        }
        out.push_str(&section);
        included_pages.push(page_num);
    }

    let last_shown = included_pages.last().copied().unwrap_or(0);
    if truncated {
        let next = last_shown + 1;
        out.push_str(&format!(
            "\n[Output truncated at {MAX_TEXT_OUTPUT_BYTES} bytes. Read remaining pages with pages=\"{next}-{total_pages}\".]\n"
        ));
    } else if last_shown < total_pages {
        let next = last_shown + 1;
        let next_end = total_pages.min(next + MAX_TEXT_PAGES_PER_CALL - 1);
        out.push_str(&format!(
            "\n[{remaining} more page{s} available. Read next chunk with pages=\"{next}-{next_end}\".]\n",
            remaining = total_pages - last_shown,
            s = if total_pages - last_shown == 1 { "" } else { "s" }
        ));
    }

    Ok(Some(ToolResult::file_operation(
        out,
        vec![],
        Some(vec![path.to_owned()]),
    )))
}

/// Render selected PDF pages to PNG images using pure-Rust `hayro` and attach
/// them into the model's visual context via `ToolResult::with_content_parts`.
fn render_visual_pages(
    path: &str,
    bytes: Vec<u8>,
    pages_spec: Option<&str>,
    forced: bool,
) -> Result<ToolResult, String> {
    let pdf = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Pdf::new(bytes)))
        .map_err(|_| format!("failed to parse PDF '{path}' (internal parser panic)"))?
        .map_err(|err| format!("failed to parse PDF '{path}': {err:?}"))?;

    let pages = pdf.pages();
    let total_pages = pages.len();
    let selected = parse_page_range(pages_spec, total_pages, MAX_VISUAL_PAGES_PER_CALL)?;

    let cache = RenderCache::new();
    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();

    let mut rendered_pages: Vec<(usize, String)> = Vec::with_capacity(selected.len());
    let mut total_png_bytes = 0usize;
    let mut stopped_early = false;

    for &page_num in &selected {
        let page = &pages[page_num - 1];
        let (w, h) = page.render_dimensions();
        if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
            continue;
        }
        let max_dim = w.max(h);
        let scale = (MAX_RENDER_DIMENSION_PX / max_dim)
            .min(DEFAULT_RENDER_SCALE)
            .max(0.25);

        let pixmap_settings = PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        };

        let png_bytes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let pixmap = render(
                page,
                &cache,
                &interpreter_settings,
                &render_settings,
                &pixmap_settings,
            );
            pixmap.into_png()
        }))
        .map_err(|_| format!("failed to render page {page_num} of '{path}'"))?
        .map_err(|err| format!("failed to encode PNG for page {page_num} of '{path}': {err}"))?;

        if total_png_bytes + png_bytes.len() > MAX_TOTAL_PNG_BYTES && !rendered_pages.is_empty() {
            stopped_early = true;
            break;
        }
        total_png_bytes += png_bytes.len();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
        rendered_pages.push((page_num, encoded));
    }

    if rendered_pages.is_empty() {
        return Err(format!(
            "PDF '{path}' had no renderable pages in the requested range"
        ));
    }

    let rendered_nums: Vec<usize> = rendered_pages.iter().map(|(n, _)| *n).collect();
    let page_summary = format_page_list(&rendered_nums);
    let reason = if forced {
        "rendered as images (visual mode)"
    } else {
        "scanned/image PDF — rendered as images for visual inspection"
    };

    let mut summary = format!("PDF: {path} (pages {page_summary} of {total_pages}, {reason})");
    let last_shown = rendered_nums.last().copied().unwrap_or(0);
    if stopped_early || last_shown < total_pages {
        let next = last_shown + 1;
        let next_end = total_pages.min(next + MAX_VISUAL_PAGES_PER_CALL - 1);
        summary.push_str(&format!(
            ". Read next pages with pages=\"{next}-{next_end}\"."
        ));
    }

    let mut content_parts = Vec::with_capacity(1 + rendered_pages.len() * 2);
    content_parts.push(AgentContentPart::text(summary.clone()));
    for (page_num, encoded) in rendered_pages {
        content_parts.push(AgentContentPart::text(format!(
            "Page {page_num} of {total_pages}:"
        )));
        content_parts.push(AgentContentPart::image_base64(&encoded, "image/png", None));
    }

    Ok(ToolResult::with_content_parts(
        summary,
        Some(vec![path.to_owned()]),
        content_parts,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid single-page PDF with the given content stream.
    fn build_minimal_pdf(stream: &str) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"%PDF-1.4\n");

        let mut offsets = Vec::new();
        let objects: Vec<String> = vec![
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_owned(),
            "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_owned(),
            format!(
                "5 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
                stream.len(),
                stream
            ),
        ];

        for obj in &objects {
            offsets.push(buf.len());
            buf.extend_from_slice(obj.as_bytes());
        }

        let xref_offset = buf.len();
        buf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        buf.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            buf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        buf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
                objects.len() + 1,
                xref_offset
            )
            .as_bytes(),
        );
        buf
    }

    #[test]
    fn parse_page_range_handles_defaults_singles_ranges_and_errors() {
        assert_eq!(parse_page_range(None, 20, 5).unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(parse_page_range(Some(""), 3, 5).unwrap(), vec![1, 2, 3]);
        assert_eq!(parse_page_range(Some("2"), 10, 5).unwrap(), vec![2]);
        assert_eq!(
            parse_page_range(Some("1-3, 7, 2"), 10, 5).unwrap(),
            vec![1, 2, 3, 7]
        );
        // End clamped to total_pages when start is valid.
        assert_eq!(parse_page_range(Some("3-99"), 4, 5).unwrap(), vec![3, 4]);
        // Out of range / invalid.
        assert!(parse_page_range(Some("0"), 10, 5).is_err());
        assert!(parse_page_range(Some("11"), 10, 5).is_err());
        assert!(parse_page_range(Some("5-2"), 10, 5).is_err());
        assert!(parse_page_range(Some("1-6"), 10, 5).is_err());
    }

    #[test]
    fn digital_pdf_extracts_text_without_images() {
        let pdf = build_minimal_pdf(
            "BT /F1 12 Tf 72 720 Td (Invoice 2026-0871 Total 148.50 EUR Status PAID for Ajelix Cloud) Tj ET",
        );
        let result = read_pdf_bytes("invoice.pdf", pdf, None, false).unwrap();
        assert!(!result.is_error);
        assert!(result.content_parts.is_none());
        assert!(result.output.contains("Invoice 2026-0871"));
        assert!(result.output.contains("148.50 EUR"));
        assert!(result.output.contains("pages 1 of 1, text extracted"));
    }

    #[test]
    fn scanned_or_blank_pdf_falls_back_to_visual_png_rendering() {
        // Vector-only / no text stream mimics a scanned PDF with no text layer.
        let pdf = build_minimal_pdf("0 0 1 rg 100 600 200 100 re f");
        let result = read_pdf_bytes("scan.pdf", pdf, None, false).unwrap();
        assert!(!result.is_error);
        assert!(result.output.contains("rendered as images"));
        let parts = result
            .content_parts
            .expect("scanned PDF should attach rendered PNG content_parts");
        assert!(parts.iter().any(|p| matches!(
            p,
            AgentContentPart::ImageUrl { image_url } if image_url.url.starts_with("data:image/png;base64,")
        )));
    }

    #[test]
    fn visual_flag_forces_png_rendering_on_digital_pdf() {
        let pdf = build_minimal_pdf(
            "BT /F1 12 Tf 72 720 Td (Chart and layout inspection test text with enough characters) Tj ET",
        );
        let result = read_pdf_bytes("chart.pdf", pdf, Some("1"), true).unwrap();
        assert!(result.output.contains("visual mode"));
        let parts = result
            .content_parts
            .expect("visual=true should attach rendered PNG content_parts");
        assert!(parts.iter().any(|p| matches!(
            p,
            AgentContentPart::ImageUrl { image_url } if image_url.url.starts_with("data:image/png;base64,")
        )));
    }

    #[test]
    fn rejects_non_pdf_bytes_cleanly() {
        let err = read_pdf_bytes("fake.pdf", b"not a pdf at all".to_vec(), None, false)
            .unwrap_err();
        assert!(err.contains("valid PDF"));
    }
}
