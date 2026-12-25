//! Platform-specific reading of HTML clipboard data (`public.html` / CF_HTML / `text/html`).
//!
//! gpui 0.2.2's `ClipboardItem` only exposes plain text and images, so this
//! module reads the native HTML flavour on demand when pasting into the rich
//! markdown editor. Every platform path bounds payload size to
//! [`MAX_HTML_BYTES`] and returns `None` on missing data, timeout, or error.

/// Maximum clipboard HTML size we are willing to read and parse (1 MiB).
pub(crate) const MAX_HTML_BYTES: usize = 1024 * 1024;

/// Reads HTML from the system clipboard if an HTML flavour is available.
///
/// Returns `None` when the clipboard has no HTML entry, exceeds [`MAX_HTML_BYTES`],
/// times out, or on unsupported platforms.
pub fn clipboard_html() -> Option<String> {
    clipboard_html_impl()
}

#[allow(unexpected_cfgs)]
#[cfg(target_os = "macos")]
fn clipboard_html_impl() -> Option<String> {
    use cocoa::appkit::NSPasteboard;
    use cocoa::base::{id, nil};
    use cocoa::foundation::{NSData, NSString};
    use objc::rc::autoreleasepool;
    use objc::runtime::{BOOL, NO};
    use objc::{msg_send, sel, sel_impl};

    autoreleasepool(|| unsafe {
        let pasteboard: id = NSPasteboard::generalPasteboard(nil);
        if pasteboard == nil {
            return None;
        }
        let types: id = pasteboard.types();
        if types == nil {
            return None;
        }
        for uti in ["public.html", "Apple HTML pasteboard type"] {
            let pboard_type: id = NSString::alloc(nil).init_str(uti);
            if pboard_type == nil {
                continue;
            }
            let _: () = msg_send![pboard_type, autorelease];

            let has_type: BOOL = msg_send![types, containsObject: pboard_type];
            if has_type == NO {
                continue;
            }
            let data: id = pasteboard.dataForType(pboard_type);
            if data == nil {
                continue;
            }
            let len = data.length() as usize;
            if len == 0 {
                continue;
            }
            if len > MAX_HTML_BYTES {
                return None;
            }
            let ptr = data.bytes() as *const u8;
            if ptr.is_null() {
                continue;
            }
            let bytes = std::slice::from_raw_parts(ptr, len);
            if let Some(html) = decode_html_bytes(bytes) {
                return Some(html);
            }
        }
        None
    })
}

#[cfg(target_os = "windows")]
fn clipboard_html_impl() -> Option<String> {
    use clipboard_win::{formats, is_format_avail, register_format, size, Clipboard, Getter};

    let fmt = register_format("HTML Format")?;
    let _clip = Clipboard::new_attempts(5).ok()?;
    if !is_format_avail(fmt.get()) {
        return None;
    }
    // Allow up to 4 KiB for the CF_HTML header alongside the 1 MiB fragment cap.
    if size(fmt.get()).is_some_and(|n| n.get() > MAX_HTML_BYTES + 4096) {
        return None;
    }
    let mut buf = Vec::new();
    formats::RawData(fmt.get()).read_clipboard(&mut buf).ok()?;
    parse_cf_html(&buf)
}

#[cfg(target_os = "linux")]
fn clipboard_html_impl() -> Option<String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        read_wayland_html()
    } else if std::env::var_os("DISPLAY").is_some() {
        read_x11_html()
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn read_wayland_html() -> Option<String> {
    use std::time::Duration;
    use wl_clipboard_rs::paste::{get_contents, ClipboardType, MimeType, Seat};

    let (pipe, _mime) = get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        MimeType::Specific("text/html"),
    )
    .ok()?;
    let bytes = read_pipe_bounded(pipe, Duration::from_millis(200))?;
    decode_html_bytes(&bytes)
}

#[cfg(target_os = "linux")]
fn read_pipe_bounded<R: std::io::Read + std::os::fd::AsRawFd>(
    mut reader: R,
    timeout: std::time::Duration,
) -> Option<Vec<u8>> {
    use std::time::Instant;

    let fd = reader.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return None;
        }
    }

    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if ready == 0 {
            return None;
        }
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => return Some(out),
                Ok(n) => {
                    if out.len() + n > MAX_HTML_BYTES {
                        return None;
                    }
                    out.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn read_x11_html() -> Option<String> {
    use std::sync::OnceLock;
    use std::time::Duration;

    static X11: OnceLock<Option<(x11_clipboard::Clipboard, x11_clipboard::Atom)>> = OnceLock::new();
    let (clip, html_atom) = X11
        .get_or_init(|| {
            let clip = x11_clipboard::Clipboard::new().ok()?;
            let atom = clip.getter.get_atom("text/html").ok()?;
            Some((clip, atom))
        })
        .as_ref()?;

    let bytes = clip
        .load(
            clip.getter.atoms.clipboard,
            *html_atom,
            clip.getter.atoms.property,
            Duration::from_millis(200),
        )
        .ok()?;
    decode_html_bytes(&bytes)
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn clipboard_html_impl() -> Option<String> {
    None
}

/// Decodes raw clipboard HTML bytes (UTF-8, optional UTF-8 BOM, or UTF-16 LE/BE with BOM),
/// enforcing [`MAX_HTML_BYTES`] and trimming trailing NUL bytes.
#[allow(dead_code)] // Used by platform backends and unit tests on all OSes.
pub fn decode_html_bytes(mut bytes: &[u8]) -> Option<String> {
    while bytes.last() == Some(&0) {
        // Only strip single NUL terminators; avoid stripping the high zero byte of UTF-16LE.
        if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
            break;
        }
        bytes = &bytes[..bytes.len() - 1];
    }
    if bytes.is_empty() || bytes.len() > MAX_HTML_BYTES {
        return None;
    }

    let decoded = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(rest, false)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(rest, true)
    } else {
        let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        String::from_utf8_lossy(rest).into_owned()
    };

    let trimmed = decoded.trim_end_matches('\0');
    if trimmed.is_empty() {
        None
    } else if trimmed.len() == decoded.len() {
        Some(decoded)
    } else {
        Some(trimmed.to_owned())
    }
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let (chunks, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = chunks
        .iter()
        .map(|&pair| {
            if big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Parses a Windows `CF_HTML` ("HTML Format") payload and extracts the HTML fragment.
///
/// Prefers `StartFragment..EndFragment` byte offsets; falls back to
/// `StartHTML..EndHTML` (and `<!--StartFragment-->`..`<!--EndFragment-->` markers
/// if present inside the HTML slice).
#[allow(dead_code)] // Used on Windows and unit-tested on all OSes.
pub fn parse_cf_html(raw: &[u8]) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_HTML_BYTES + 8192 {
        return None;
    }

    let mut has_version = false;
    let mut start_html: Option<usize> = None;
    let mut end_html: Option<usize> = None;
    let mut start_frag: Option<usize> = None;
    let mut end_frag: Option<usize> = None;

    // Header lines are ASCII key:value pairs preceding the HTML payload.
    let scan_limit = raw.len().min(4096);
    let mut pos = 0;
    while pos < scan_limit {
        let rel_nl = raw[pos..scan_limit].iter().position(|&b| b == b'\n');
        let line_end = match rel_nl {
            Some(off) => pos + off,
            None => scan_limit,
        };
        let line = raw[pos..line_end]
            .strip_suffix(b"\r")
            .unwrap_or(&raw[pos..line_end]);
        pos = if rel_nl.is_some() {
            line_end + 1
        } else {
            scan_limit
        };

        if line.is_empty() || line.starts_with(b"<") {
            break;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            break;
        };
        let Some((key, val)) = text.split_once(':') else {
            break;
        };
        let key = key.trim();
        let val = val.trim();
        if key.eq_ignore_ascii_case("Version") {
            has_version = !val.is_empty();
        } else if key.eq_ignore_ascii_case("StartHTML") {
            start_html = parse_cf_offset(val);
        } else if key.eq_ignore_ascii_case("EndHTML") {
            end_html = parse_cf_offset(val);
        } else if key.eq_ignore_ascii_case("StartFragment") {
            start_frag = parse_cf_offset(val);
        } else if key.eq_ignore_ascii_case("EndFragment") {
            end_frag = parse_cf_offset(val);
        }
    }

    if !has_version {
        return None;
    }

    let fragment = match (start_frag, end_frag) {
        (Some(s), Some(e)) if s <= e && e <= raw.len() => &raw[s..e],
        _ => match (start_html, end_html) {
            (Some(s), Some(e)) if s <= e && e <= raw.len() => extract_comment_fragment(&raw[s..e]),
            _ => return None,
        },
    };

    decode_html_bytes(fragment)
}

fn parse_cf_offset(val: &str) -> Option<usize> {
    let n: isize = val.parse().ok()?;
    usize::try_from(n).ok()
}

fn extract_comment_fragment(html: &[u8]) -> &[u8] {
    const START_MARK: &[u8] = b"<!--StartFragment-->";
    const END_MARK: &[u8] = b"<!--EndFragment-->";
    let Some(s_idx) = html.windows(START_MARK.len()).position(|w| w == START_MARK) else {
        return html;
    };
    let after_start = s_idx + START_MARK.len();
    let Some(e_rel) = html[after_start..]
        .windows(END_MARK.len())
        .position(|w| w == END_MARK)
    else {
        return html;
    };
    &html[after_start..after_start + e_rel]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_cf_html(prefix: &str, fragment: &str, suffix: &str) -> Vec<u8> {
        let placeholder = concat!(
            "Version:0.9\r\n",
            "StartHTML:0000000000\r\n",
            "EndHTML:0000000000\r\n",
            "StartFragment:0000000000\r\n",
            "EndFragment:0000000000\r\n",
        );
        let start_html = placeholder.len();
        let start_frag = start_html + prefix.len();
        let end_frag = start_frag + fragment.len();
        let end_html = end_frag + suffix.len();
        format!(
            "Version:0.9\r\n\
             StartHTML:{start_html:010}\r\n\
             EndHTML:{end_html:010}\r\n\
             StartFragment:{start_frag:010}\r\n\
             EndFragment:{end_frag:010}\r\n\
             {prefix}{fragment}{suffix}"
        )
        .into_bytes()
    }

    #[test]
    fn parse_cf_html_extracts_fragment() {
        let raw = build_cf_html(
            "<html>\r\n<body>\r\n<!--StartFragment-->",
            "<p>Hello <b>world</b></p>",
            "<!--EndFragment-->\r\n</body>\r\n</html>",
        );
        assert_eq!(
            parse_cf_html(&raw).as_deref(),
            Some("<p>Hello <b>world</b></p>")
        );
    }

    #[test]
    fn parse_cf_html_supports_utf8_thai_and_lf_headers() {
        let header_stub = "Version:0.9\nStartHTML:0000000000\nEndHTML:0000000000\nStartFragment:0000000000\nEndFragment:0000000000\n";
        let prefix = "<html><body><!--StartFragment-->";
        let frag = "<p>สวัสดี <strong>โลก</strong></p>";
        let suffix = "<!--EndFragment--></body></html>";
        let sh = header_stub.len();
        let sf = sh + prefix.len();
        let ef = sf + frag.len();
        let eh = ef + suffix.len();
        let raw = format!(
            "Version:0.9\nStartHTML:{sh:010}\nEndHTML:{eh:010}\nStartFragment:{sf:010}\nEndFragment:{ef:010}\n{prefix}{frag}{suffix}"
        );
        assert_eq!(parse_cf_html(raw.as_bytes()).as_deref(), Some(frag));
    }

    #[test]
    fn parse_cf_html_falls_back_to_start_end_html_when_fragment_missing() {
        let hdr = "Version:0.9\r\nStartHTML:0000000103\r\nEndHTML:0000000174\r\nStartFragment:-1\r\nEndFragment:-1\r\n";
        let body = "<html><body><!--StartFragment--><p>Hi</p><!--EndFragment--></body></html>";
        let real_hdr = format!(
            "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:-1\r\nEndFragment:-1\r\n",
            hdr.len(),
            hdr.len() + body.len()
        );
        let raw = format!("{real_hdr}{body}");
        assert_eq!(parse_cf_html(raw.as_bytes()).as_deref(), Some("<p>Hi</p>"));
    }

    #[test]
    fn parse_cf_html_rejects_corrupted_or_out_of_bounds_offsets() {
        assert_eq!(parse_cf_html(b""), None);
        assert_eq!(parse_cf_html(b"<p>raw html without header</p>"), None);
        let bad_bounds = b"Version:0.9\r\nStartHTML:0\r\nEndHTML:99999\r\nStartFragment:500\r\nEndFragment:9999\r\n<p>hi</p>";
        assert_eq!(parse_cf_html(bad_bounds), None);
        let inverted = b"Version:0.9\r\nStartFragment:90\r\nEndFragment:80\r\n<p>hi</p>";
        assert_eq!(parse_cf_html(inverted), None);
    }

    #[test]
    fn parse_cf_html_rejects_oversized_fragment() {
        let big = "a".repeat(MAX_HTML_BYTES + 10);
        let raw = build_cf_html("<html><body>", &big, "</body></html>");
        assert_eq!(parse_cf_html(&raw), None);
    }

    #[test]
    fn decode_html_bytes_handles_boms_and_limits() {
        assert_eq!(decode_html_bytes(b""), None);
        assert_eq!(decode_html_bytes(b"\0\0"), None);
        assert_eq!(
            decode_html_bytes(b"\xEF\xBB\xBF<p>hi</p>\0").as_deref(),
            Some("<p>hi</p>")
        );
        // UTF-16 LE BOM: "<p>A</p>"
        let mut utf16le = vec![0xFF, 0xFE];
        for u in "<p>A</p>".encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_html_bytes(&utf16le).as_deref(), Some("<p>A</p>"));

        let oversized = vec![b'x'; MAX_HTML_BYTES + 1];
        assert_eq!(decode_html_bytes(&oversized), None);
    }
}
