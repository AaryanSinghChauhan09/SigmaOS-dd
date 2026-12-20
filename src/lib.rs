// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of the GNU coreutils dd(1) support core:
//! quotearg locale/shell quoting for diagnostics, errno_str,
//! gnulib xstrtol suffix parsing, human.c human_readable stats
//! formatting, translation tables, and the dd_copy engine.
#![allow(missing_docs)]

use std::sync::OnceLock;

// ------------------------------------------------------------------
// Locale detection (gnulib gettext_quote / MB_CUR_MAX)
// ------------------------------------------------------------------

/// Whether the locale codeset is UTF-8 (single-byte locales get ''
/// quotes and per-byte isprint checks, like MB_CUR_MAX == 1).
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // SAFETY: one-time locale probe at first use.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            let cs = libc::nl_langinfo(libc::CODESET);
            if cs.is_null() {
                return false;
            }
            let v = std::ffi::CStr::from_ptr(cs).to_string_lossy();
            let u = v.to_ascii_uppercase();
            u.contains("UTF-8") || u.contains("UTF8")
        }
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}

// ------------------------------------------------------------------
// quotearg: faithful port of quotearg_buffer_restyled for the styles
// pathchk needs (shell_escape+colon, shell_escape_always, locale).
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    /// Resolved shell_always_quoting_style (all shell styles resolve
    /// to this inside quotearg_buffer_restyled).
    ShellAlways,
    /// c_quoting_style (single-quote restyle).
    CQuote,
    /// locale_quoting_style.
    Locale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    /// START_ESC — Err means C `goto force_outer_quoting_style`.
    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    /// END_ESC — runs before every store_c.
    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

/// UTF-8 quote marks for locale_quoting_style (gettext_quote fallback).
fn locale_quotes() -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else {
        (b"'", b"'")
    }
}

/// scan one char / multibyte sequence: (length, printable)
fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

extern "C" {
    /// POSIX iswprint(3); wint_t is u32 on Linux.
    fn iswprint(wc: u32) -> i32;
}

/// gnulib c32isprint on glibc/Linux resolves to the system iswprint(3)
/// under the (already set) locale.
fn is_c32print(ch: char) -> bool {
    // SAFETY: iswprint is always safe to call; the locale was set by
    // is_utf8_locale() before any multibyte scan.
    unsafe { iswprint(ch as u32) != 0 }
}

/// Result of one quotearg_buffer_restyled pass: output bytes plus the
/// state variables that persist across C's `goto process_input`
/// re-run (pending_shell_escape_end, encountered_single_quote,
/// all_c_and_shell_quote_compat are declared before the label in
/// coreutils 9.4's quotearg.c and therefore carry over).
#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

/// One pass of quotearg_buffer_restyled.
/// `pending0` seeds pending_shell_escape_end (nonzero only on the
/// C-faithful re-run after the single-quote scan pass).
/// Err(()) == C `goto force_outer_quoting_style`.
fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale {
        locale_quotes()
    } else {
        (&b"'"[..], &b"'"[..])
    };
    // quote_string: c/shell styles use "'" (shell) or "\"" (c);
    // locale uses right_quote.
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale => right_quote,
        _ => b"'",
    };
    // is_shell: C `quoting_style == shell_always_quoting_style` after
    // style resolution — true for both ShellAlways and CQuote? No:
    // CQuote is the literal c_quoting_style, not shell_always.
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    // ---- style-resolution switch ----
    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        // backslash_escapes && style != shell_always && quote_string_len
        // && memeq(arg+i, quote_string)
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                // c = '0' → store_c stores '0' after the escape prefix
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                // trigraph split only for c_quoting_style with
                // QA_SPLIT_TRIGRAPHS — never set for our callers.
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    // goto store_c: raw backslash
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    // isolated → falls into #/~ group → i==0 →
                    // space/special group
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                // multibyte sequence or unprintable unibyte char
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        // quote_these_too escape: consulted when
        // ((backslash_escapes && style != shell_always) || elide)
        // && quote_these_too && bit(c).  backslash_escapes and
        // quote_string_len are always true for our styles; only ':'
        // is ever flagged.
        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    // closing quote_string
    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

/// Non-elide shell_always pass with the C-faithful single-quote
/// handling: a scan pass detects whether every character is compatible
/// with both C and shell quoting; if so the result is restyled to
/// c_quoting_style, otherwise the pass re-runs with
/// pending_shell_escape_end carried over from the scan.
fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
/// Used for file-name diagnostics (coreutils quotef).
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style — always '…' quoted,
/// restyled to "…" when a single quote is the only problem.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}
/// Mirrors gnulib `emit_ancillary_info`: returns true when the
/// effective LC_MESSAGES locale name starts with "en_" (English
/// locales suppress the --help translation-bugs line). Applies
/// `setlocale(LC_ALL, "")` first, like `initialize_main`.
pub fn lc_messages_is_en() -> bool {
    // SAFETY: setlocale with valid category and ""/NULL pointers is
    // always safe; the returned pointer is a static C string.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        let p = libc::setlocale(libc::LC_MESSAGES, std::ptr::null());
        if p.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(p).to_bytes().starts_with(b"en_")
    }
}

use std::ffi::CStr;
#[cfg(unix)]
#[allow(dead_code)]
fn errno() -> i32 {
    // SAFETY: __errno_location is always available on Linux/glibc.
    unsafe { *libc::__errno_location() }
}

fn errno_set(e: i32) {
    // SAFETY: __errno_location is always available on Linux/glibc.
    unsafe {
        *libc::__errno_location() = e;
    }
}

/// strerror(3) text for `errno`, matching error(3) output.
pub fn errno_str(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a pointer to a static C string.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}

#[allow(dead_code)]
fn c_str(bytes: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(bytes).expect("argv strings cannot contain NUL")
}

/// Copy a possibly-null C string into owned bytes.
#[allow(dead_code)]
unsafe fn cstr_bytes(p: *const libc::c_char) -> Option<Vec<u8>> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_bytes().to_vec())
    }
}

// ==================================================================
// shell_escape (non-always) quoting — quotearg_n_style(1,
// shell_escape_quoting_style) for diagnose_leading_hyphen.
// ==================================================================

/// shell_escape_quoting_style without colon quoting: quotes only
/// when the name contains shell-special characters.
pub fn quote_shell(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, false, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

static ASCII_TO_EBCDIC: [u8; 256] = [
    0x00, 0x01, 0x02, 0x03, 0x37, 0x2d, 0x2e, 0x2f, 0x16, 0x05, 0x25, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    0x10, 0x11, 0x12, 0x13, 0x3c, 0x3d, 0x32, 0x26, 0x18, 0x19, 0x3f, 0x27, 0x1c, 0x1d, 0x1e, 0x1f,
    0x40, 0x5a, 0x7f, 0x7b, 0x5b, 0x6c, 0x50, 0x7d, 0x4d, 0x5d, 0x5c, 0x4e, 0x6b, 0x60, 0x4b, 0x61,
    0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0x7a, 0x5e, 0x4c, 0x7e, 0x6e, 0x6f,
    0x7c, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6,
    0xd7, 0xd8, 0xd9, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xad, 0xe0, 0xbd, 0x9a, 0x6d,
    0x79, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96,
    0x97, 0x98, 0x99, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xc0, 0x4f, 0xd0, 0x5f, 0x07,
    0x20, 0x21, 0x22, 0x23, 0x24, 0x15, 0x06, 0x17, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x09, 0x0a, 0x1b,
    0x30, 0x31, 0x1a, 0x33, 0x34, 0x35, 0x36, 0x08, 0x38, 0x39, 0x3a, 0x3b, 0x04, 0x14, 0x3e, 0xe1,
    0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57,
    0x58, 0x59, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75,
    0x76, 0x77, 0x78, 0x80, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x6a, 0x9b, 0x9c, 0x9d, 0x9e,
    0x9f, 0xa0, 0xaa, 0xab, 0xac, 0x4a, 0xae, 0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xa1, 0xbe, 0xbf, 0xca, 0xcb, 0xcc, 0xcd, 0xce, 0xcf, 0xda, 0xdb,
    0xdc, 0xdd, 0xde, 0xdf, 0xea, 0xeb, 0xec, 0xed, 0xee, 0xef, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff,
];

static ASCII_TO_IBM: [u8; 256] = [
    0x00, 0x01, 0x02, 0x03, 0x37, 0x2d, 0x2e, 0x2f, 0x16, 0x05, 0x25, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    0x10, 0x11, 0x12, 0x13, 0x3c, 0x3d, 0x32, 0x26, 0x18, 0x19, 0x3f, 0x27, 0x1c, 0x1d, 0x1e, 0x1f,
    0x40, 0x5a, 0x7f, 0x7b, 0x5b, 0x6c, 0x50, 0x7d, 0x4d, 0x5d, 0x5c, 0x4e, 0x6b, 0x60, 0x4b, 0x61,
    0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0x7a, 0x5e, 0x4c, 0x7e, 0x6e, 0x6f,
    0x7c, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6,
    0xd7, 0xd8, 0xd9, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xad, 0xe0, 0xbd, 0x5f, 0x6d,
    0x79, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96,
    0x97, 0x98, 0x99, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xc0, 0x4f, 0xd0, 0xa1, 0x07,
    0x20, 0x21, 0x22, 0x23, 0x24, 0x15, 0x06, 0x17, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x09, 0x0a, 0x1b,
    0x30, 0x31, 0x1a, 0x33, 0x34, 0x35, 0x36, 0x08, 0x38, 0x39, 0x3a, 0x3b, 0x04, 0x14, 0x3e, 0xe1,
    0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57,
    0x58, 0x59, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75,
    0x76, 0x77, 0x78, 0x80, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x9a, 0x9b, 0x9c, 0x9d, 0x9e,
    0x9f, 0xa0, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xca, 0xcb, 0xcc, 0xcd, 0xce, 0xcf, 0xda, 0xdb,
    0xdc, 0xdd, 0xde, 0xdf, 0xea, 0xeb, 0xec, 0xed, 0xee, 0xef, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff,
];

static EBCDIC_TO_ASCII: [u8; 256] = [
    0x00, 0x01, 0x02, 0x03, 0x9c, 0x09, 0x86, 0x7f, 0x97, 0x8d, 0x8e, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    0x10, 0x11, 0x12, 0x13, 0x9d, 0x85, 0x08, 0x87, 0x18, 0x19, 0x92, 0x8f, 0x1c, 0x1d, 0x1e, 0x1f,
    0x80, 0x81, 0x82, 0x83, 0x84, 0x0a, 0x17, 0x1b, 0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x05, 0x06, 0x07,
    0x90, 0x91, 0x16, 0x93, 0x94, 0x95, 0x96, 0x04, 0x98, 0x99, 0x9a, 0x9b, 0x14, 0x15, 0x9e, 0x1a,
    0x20, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xd5, 0x2e, 0x3c, 0x28, 0x2b, 0x7c,
    0x26, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0x21, 0x24, 0x2a, 0x29, 0x3b, 0x7e,
    0x2d, 0x2f, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xcb, 0x2c, 0x25, 0x5f, 0x3e, 0x3f,
    0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0, 0xc1, 0xc2, 0x60, 0x3a, 0x23, 0x40, 0x27, 0x3d, 0x22,
    0xc3, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9,
    0xca, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0x5e, 0xcc, 0xcd, 0xce, 0xcf, 0xd0,
    0xd1, 0xe5, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0xd2, 0xd3, 0xd4, 0x5b, 0xd6, 0xd7,
    0xd8, 0xd9, 0xda, 0xdb, 0xdc, 0xdd, 0xde, 0xdf, 0xe0, 0xe1, 0xe2, 0xe3, 0xe4, 0x5d, 0xe6, 0xe7,
    0x7b, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0xe8, 0xe9, 0xea, 0xeb, 0xec, 0xed,
    0x7d, 0x4a, 0x4b, 0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x52, 0xee, 0xef, 0xf0, 0xf1, 0xf2, 0xf3,
    0x5c, 0x9f, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff,
];

// ==================================================================
// dd.c — constants, symbol tables, parse_integer (xstrtol)
// ==================================================================

/// Conversion bit masks (dd.c enum).
mod conv {
    pub const ASCII: i32 = 0o1;
    pub const EBCDIC: i32 = 0o2;
    pub const IBM: i32 = 0o4;
    pub const BLOCK: i32 = 0o10;
    pub const UNBLOCK: i32 = 0o20;
    pub const LCASE: i32 = 0o40;
    pub const UCASE: i32 = 0o100;
    pub const SWAB: i32 = 0o200;
    pub const NOERROR: i32 = 0o400;
    pub const NOTRUNC: i32 = 0o1000;
    pub const SYNC: i32 = 0o2000;
    pub const TWOBUFS: i32 = 0o4000;
    pub const NOCREAT: i32 = 0o10000;
    pub const EXCL: i32 = 0o20000;
    pub const FDATASYNC: i32 = 0o40000;
    pub const FSYNC: i32 = 0o100000;
    pub const SPARSE: i32 = 0o200000;
}

/// Status levels.
#[derive(Clone, Copy, PartialEq)]
pub enum StatusLevel {
    /// STATUS_NONE
    None,
    /// STATUS_NOXFER
    Noxfer,
    /// STATUS_DEFAULT
    Default,
    /// STATUS_PROGRESS
    Progress,
}

/// symbol_value entry for conv=/iflag=/oflag=/status= parsing.
struct SymVal {
    name: &'static str,
    value: i32,
}

const CONVERSIONS: &[SymVal] = &[
    SymVal {
        name: "ascii",
        value: conv::ASCII | conv::UNBLOCK | conv::TWOBUFS,
    },
    SymVal {
        name: "ebcdic",
        value: conv::EBCDIC | conv::BLOCK | conv::TWOBUFS,
    },
    SymVal {
        name: "ibm",
        value: conv::IBM | conv::BLOCK | conv::TWOBUFS,
    },
    SymVal {
        name: "block",
        value: conv::BLOCK | conv::TWOBUFS,
    },
    SymVal {
        name: "unblock",
        value: conv::UNBLOCK | conv::TWOBUFS,
    },
    SymVal {
        name: "lcase",
        value: conv::LCASE | conv::TWOBUFS,
    },
    SymVal {
        name: "ucase",
        value: conv::UCASE | conv::TWOBUFS,
    },
    SymVal {
        name: "sparse",
        value: conv::SPARSE,
    },
    SymVal {
        name: "swab",
        value: conv::SWAB | conv::TWOBUFS,
    },
    SymVal {
        name: "noerror",
        value: conv::NOERROR,
    },
    SymVal {
        name: "nocreat",
        value: conv::NOCREAT,
    },
    SymVal {
        name: "excl",
        value: conv::EXCL,
    },
    SymVal {
        name: "notrunc",
        value: conv::NOTRUNC,
    },
    SymVal {
        name: "sync",
        value: conv::SYNC,
    },
    SymVal {
        name: "fdatasync",
        value: conv::FDATASYNC,
    },
    SymVal {
        name: "fsync",
        value: conv::FSYNC,
    },
];

// Private flag bits (disjoint from O_* values, like dd.c's FFS_MASK).
const O_FULLBLOCK: i32 = 1 << 30;
const O_NOCACHE: i32 = 1 << 29;
const O_COUNT_BYTES: i32 = 1 << 28;
const O_SKIP_BYTES: i32 = 1 << 27;
const O_SEEK_BYTES: i32 = 1 << 26;
const O_NOLINKS: i32 = 1 << 25;
const DEFAULT_BLOCKSIZE: usize = 512;
/// Private bits that must never reach fcntl(2).
const PRIVATE_FLAG_BITS: i32 =
    O_FULLBLOCK | O_NOCACHE | O_COUNT_BYTES | O_SKIP_BYTES | O_SEEK_BYTES | O_NOLINKS;

const FLAGS: &[SymVal] = &[
    SymVal {
        name: "append",
        value: libc::O_APPEND,
    },
    SymVal {
        name: "binary",
        value: 0,
    },
    SymVal {
        name: "cio",
        value: 0,
    },
    SymVal {
        name: "direct",
        value: libc::O_DIRECT,
    },
    SymVal {
        name: "directory",
        value: libc::O_DIRECTORY,
    },
    SymVal {
        name: "dsync",
        value: libc::O_DSYNC,
    },
    SymVal {
        name: "noatime",
        value: libc::O_NOATIME,
    },
    SymVal {
        name: "nocache",
        value: O_NOCACHE,
    },
    SymVal {
        name: "noctty",
        value: libc::O_NOCTTY,
    },
    SymVal {
        name: "nofollow",
        value: libc::O_NOFOLLOW,
    },
    SymVal {
        name: "nolinks",
        value: O_NOLINKS,
    },
    SymVal {
        name: "nonblock",
        value: libc::O_NONBLOCK,
    },
    SymVal {
        name: "sync",
        value: libc::O_SYNC,
    },
    SymVal {
        name: "text",
        value: 0,
    },
    SymVal {
        name: "fullblock",
        value: O_FULLBLOCK,
    },
    SymVal {
        name: "count_bytes",
        value: O_COUNT_BYTES,
    },
    SymVal {
        name: "skip_bytes",
        value: O_SKIP_BYTES,
    },
    SymVal {
        name: "seek_bytes",
        value: O_SEEK_BYTES,
    },
];

const STATUSES: &[SymVal] = &[
    SymVal {
        name: "none",
        value: 1,
    },
    SymVal {
        name: "noxfer",
        value: 2,
    },
    SymVal {
        name: "progress",
        value: 3,
    },
];

/// strtol_error bits (gnulib xstrtol).
#[derive(Clone, Copy, PartialEq)]
pub enum StrtolErr {
    /// LONGINT_OK
    Ok,
    /// LONGINT_OVERFLOW
    Overflow,
    /// LONGINT_INVALID_SUFFIX_CHAR
    InvalidSuffix,
    /// LONGINT_INVALID
    Invalid,
}

const LONGINT_OVERFLOW: u8 = 1;
const LONGINT_INVALID_SUFFIX_CHAR: u8 = 2;
const LONGINT_INVALID: u8 = 4;

/// xstrtoumax base-10 with dd's suffix set "bcEGkKMPQRTwYZ0".
/// Returns (value clamped to u128, error_bits, suffix_pos).
fn xstrtoumax_dd(s: &[u8]) -> (u128, u8, usize) {
    // strtoumax on unsigned type: leading whitespace ok, '-' invalid.
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < s.len() && s[i] == b'-' {
        return (0, LONGINT_INVALID, i);
    }
    let digits_start = i;
    let mut n: u128 = 0;
    let mut of = false;
    while i < s.len() && s[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((s[i] - b'0') as u128);
        if n > u64::MAX as u128 {
            of = true;
        }
        i += 1;
    }
    let mut err = 0u8;
    let mut tmp = n;
    if i == digits_start {
        // No digits: valid only if first suffix char is in the set → 1.
        const VALID: &[u8] = b"bcEGkKMPQRTwYZ0";
        if i < s.len() && VALID.contains(&s[i]) {
            tmp = 1;
        } else {
            return (0, LONGINT_INVALID, i);
        }
    } else if of {
        err |= LONGINT_OVERFLOW;
        tmp = u128::MAX;
    }

    if i >= s.len() {
        return (tmp, err, i);
    }

    const VALID: &[u8] = b"bcEGkKMPQRTwYZ0";
    if !VALID.contains(&s[i]) {
        return (tmp, err | LONGINT_INVALID_SUFFIX_CHAR, i);
    }

    // Optional second suffix: '0' flag present → iB/D/B forms.
    let c = s[i];
    let mut base: u128 = 1024;
    let mut suffixes = 1usize;
    if matches!(
        c,
        b'E' | b'G'
            | b'g'
            | b'k'
            | b'K'
            | b'M'
            | b'm'
            | b'P'
            | b'Q'
            | b'R'
            | b'T'
            | b't'
            | b'Y'
            | b'Z'
    ) && i + 1 < s.len()
    {
        match s[i + 1] {
            b'i' => {
                if i + 2 < s.len() && s[i + 2] == b'B' {
                    suffixes += 2;
                }
            }
            b'B' | b'D' => {
                base = 1000;
                suffixes += 1;
            }
            _ => {}
        }
    }

    let (mul_err, mul) = suffix_multiplier(c, base);
    err |= mul_err;
    // bkm_scale_by_power loops scale per power.
    let powers: u32 = match c {
        b'b' => return (scale_to(tmp, 512), err, i + suffixes.min(s.len() - i)),
        b'B' => return (scale_to(tmp, 1024), err, i + suffixes.min(s.len() - i)),
        b'c' => 0,
        b'E' => 6,
        b'G' | b'g' => 3,
        b'k' | b'K' => 1,
        b'M' | b'm' => 2,
        b'P' => 5,
        b'Q' => 10,
        b'R' => 9,
        b'T' | b't' => 4,
        b'w' => return (scale_to(tmp, 2), err, i + suffixes.min(s.len() - i)),
        b'Y' => 8,
        b'Z' => 7,
        _ => return (tmp, err | LONGINT_INVALID_SUFFIX_CHAR, i),
    };
    let _ = mul;
    for _ in 0..powers {
        if scale_mul(&mut tmp, base) {
            err |= LONGINT_OVERFLOW;
        }
    }
    i += suffixes;
    if i < s.len() {
        return (tmp, err | LONGINT_INVALID_SUFFIX_CHAR, i);
    }
    (tmp, err, i)
}

fn suffix_multiplier(_c: u8, _base: u128) -> (u8, u128) {
    (0, 0)
}

fn scale_to(x: u128, f: u128) -> u128 {
    x.saturating_mul(f)
}

/// bkm_scale: multiply with overflow clamp + flag.
fn scale_mul(x: &mut u128, f: u128) -> bool {
    match x.checked_mul(f) {
        Some(v) => {
            *x = v;
            false
        }
        None => {
            *x = u128::MAX;
            true
        }
    }
}

// ==================================================================
// lib/human.c — human_readable (dd's option subset)
// ==================================================================

/// human_autoscale | human_round_to_nearest | human_space_before_unit
/// | human_SI | human_B — dd's human_opts.
const HUMAN_AUTOSCALE: i32 = 1;
const HUMAN_ROUND_TO_NEAREST: i32 = 2;
const HUMAN_SPACE_BEFORE_UNIT: i32 = 4;
const HUMAN_SI: i32 = 8;
const HUMAN_B: i32 = 16;
const HUMAN_BASE_1024: i32 = 32;

const POWER_LETTER: &[u8] = b"\0KMGTPEZYRQ";

/// C "%g" with default precision 6: %e if exp < -4 or >= 6 else %f,
/// trailing zeros stripped.
pub fn format_g(v: f64) -> Vec<u8> {
    if v == 0.0 {
        return b"0".to_vec();
    }
    // Determine decimal exponent of the value.
    let exp = v.abs().log10().floor() as i32;
    if !(-4..6).contains(&exp) {
        // %e style with 6 sig digits then strip.
        let s = format!("{:.*e}", 5, v);
        strip_g_zeros(s.into_bytes(), true)
    } else {
        let decimals = (5 - exp).max(0) as usize;
        let s = format!("{:.*}", decimals, v);
        strip_g_zeros(s.into_bytes(), false)
    }
}

fn strip_g_zeros(mut s: Vec<u8>, exp_form: bool) -> Vec<u8> {
    if exp_form {
        // "d.dddddde±X" → strip mantissa zeros, keep exponent.
        if let Some(epos) = s.iter().position(|&b| b == b'e') {
            let mut mant = s[..epos].to_vec();
            let exp = s[epos..].to_vec();
            while mant.last() == Some(&b'0') {
                mant.pop();
            }
            if mant.last() == Some(&b'.') {
                mant.pop();
            }
            mant.extend_from_slice(&exp);
            return mant;
        }
        return s;
    }
    if s.contains(&b'.') {
        while s.last() == Some(&b'0') {
            s.pop();
        }
        if s.last() == Some(&b'.') {
            s.pop();
        }
    }
    s
}

/// localeconv()->decimal_point ("." fallback).
fn decimal_point() -> Vec<u8> {
    // SAFETY: localeconv returns a static struct.
    unsafe {
        let l = libc::localeconv();
        if l.is_null() || (*l).decimal_point.is_null() {
            return b".".to_vec();
        }
        std::ffi::CStr::from_ptr((*l).decimal_point)
            .to_bytes()
            .to_vec()
    }
}

/// human_readable port for dd's option set (autoscale|nearest|
/// space_before_unit|SI|B, base selectable). n in from_block_size
/// units → formatted string in to_block_size units.
#[allow(unused_assignments)]
pub fn human_readable(n: u64, opts: i32, from_bs: u64, to_bs: u64) -> Vec<u8> {
    let base: u64 = if opts & HUMAN_BASE_1024 != 0 {
        1024
    } else {
        1000
    };
    let autoscale = opts & HUMAN_AUTOSCALE != 0;
    let round_nearest = opts & HUMAN_ROUND_TO_NEAREST != 0;
    let decpoint = decimal_point();
    const EXP_MAX: i32 = 10; // exponent_max = sizeof(power_letter)-1

    // Integer-arithmetic fast path eligibility (same conditions as C).
    let int_path = if to_bs <= from_bs {
        from_bs % to_bs == 0
            && n.checked_mul(from_bs / to_bs)
                .is_some_and(|v| v / (from_bs / to_bs) == n)
    } else {
        from_bs != 0 && to_bs % from_bs == 0
    };

    if !int_path {
        // Float path (long double ~ f64).
        let damt = n as f64 * (from_bs as f64 / to_bs as f64);

        let mut exponent: i32 = -1;
        let buf: Vec<u8> = if !autoscale {
            format!("{:.0}", damt).into_bytes()
        } else {
            let mut e = 1.0f64;
            exponent = 0;
            loop {
                e *= base as f64;
                exponent += 1;
                if e * base as f64 > damt || exponent >= EXP_MAX {
                    break;
                }
            }
            let v = damt / e;
            let mut s = format!("{:.1}", v).into_bytes();
            let nonintegerlen = decpoint.len() + 1;
            let threshold = 1 + nonintegerlen + usize::from(opts & HUMAN_BASE_1024 == 0);
            // human_suppress_point_zero is unset for dd → only the
            // length condition can trigger the %.0f reformat.
            if s.len() > threshold {
                s = format!("{:.0}", v).into_bytes();
            }
            s
        };
        let mut out = buf;
        append_suffix(&mut out, exponent, opts, base, to_bs);
        return out;
    }

    // Integer path.
    let mut amt: u64;
    let mut tenths: u64 = 0;
    let mut rounding: u64 = 0;
    if to_bs <= from_bs {
        let mult = from_bs / to_bs;
        amt = n * mult; // exactness verified above
        tenths = 0;
        rounding = 0;
    } else {
        let div = to_bs / from_bs;
        let r10 = (n % div) * 10;
        let r2 = (r10 % div) * 2;
        amt = n / div;
        tenths = r10 / div;
        rounding = if r2 < div {
            u64::from(r2 > 0)
        } else {
            2 + u64::from(div < r2)
        };
    }

    let mut exponent: i32 = -1;
    let mut frac_tenths: Option<u8> = None;

    if autoscale {
        exponent = 0;
        if base <= amt {
            loop {
                let r10 = (amt % base) * 10 + tenths;
                let r2 = (r10 % base) * 2 + (rounding >> 1);
                amt /= base;
                tenths = r10 / base;
                rounding = if r2 < base {
                    u64::from(r2 + rounding != 0)
                } else {
                    2 + u64::from(base < r2 + rounding)
                };
                exponent += 1;
                if !(base <= amt) || exponent >= EXP_MAX {
                    break;
                }
            }
            if amt < 10 {
                let do_round = if round_nearest {
                    2 < rounding + (tenths & 1)
                } else {
                    false
                };
                if do_round {
                    tenths += 1;
                    rounding = 0;
                    if tenths == 10 {
                        amt += 1;
                        tenths = 0;
                    }
                }
                if amt < 10 {
                    // !suppress_point_zero → always emit ".tenths".
                    frac_tenths = Some(tenths as u8);
                }
            }
        }
    }

    // Units-place rounding (all integer-path results).
    if round_nearest {
        let cond = 5 < tenths + u64::from(rounding + (amt & 1) > 0);
        if cond {
            amt += 1;
            if autoscale && amt == base && exponent < EXP_MAX {
                exponent += 1;
                amt = 1;
                frac_tenths = Some(0);
            }
        }
    }

    let mut out = Vec::new();
    let mut a = amt;
    let mut ds = Vec::new();
    loop {
        ds.push(b'0' + (a % 10) as u8);
        a /= 10;
        if a == 0 {
            break;
        }
    }
    ds.reverse();
    out.extend_from_slice(&ds);
    if let Some(t) = frac_tenths {
        out.extend_from_slice(&decpoint);
        out.push(b'0' + t);
    }
    append_suffix(&mut out, exponent, opts, base, to_bs);
    out
}

/// Append the SI/IEC suffix (space + letter + B/iB) like human.c.
fn append_suffix(out: &mut Vec<u8>, exponent: i32, opts: i32, base: u64, to_bs: u64) {
    if opts & HUMAN_SI == 0 {
        return;
    }
    let mut exp = exponent;
    if exp < 0 {
        // exponent = ceil-ish log_base(to_block_size); for dd's
        // calls exponent>=0 whenever autoscale ran. Compute anyway.
        exp = 0;
        let mut p: u64 = 1;
        while p < to_bs && exp < 10 {
            p *= base;
            exp += 1;
        }
    }
    if (exp != 0 || opts & HUMAN_B != 0) && opts & HUMAN_SPACE_BEFORE_UNIT != 0 {
        out.push(b' ');
    }
    if exp != 0 {
        out.push(if base == 1000 && exp == 1 {
            b'k'
        } else {
            POWER_LETTER[exp as usize]
        });
    }
    if opts & HUMAN_B != 0 {
        if base == 1024 && exp != 0 {
            out.push(b'i');
        }
        out.push(b'B');
    }
}

// ==================================================================
// dd.c — engine state + I/O core
// ==================================================================

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

static INTERRUPT_SIGNAL: AtomicI32 = AtomicI32::new(0);
static INFO_SIGNAL_COUNT: AtomicUsize = AtomicUsize::new(0);

extern "C" fn interrupt_handler(sig: i32) {
    INTERRUPT_SIGNAL.store(sig, Ordering::SeqCst);
}
extern "C" fn siginfo_handler(_sig: i32) {
    INFO_SIGNAL_COUNT.fetch_add(1, Ordering::SeqCst);
}

/// gethrxtime(): CLOCK_MONOTONIC ns.
fn hrxtime() -> i128 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid pointers.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as i128 * 1_000_000_000 + ts.tv_nsec as i128
}

/// Output file name for diagnostics (C: output_file may be nullptr
/// until set_fd_flags assigns "standard output" — we use the same).
fn prog_diag(prog: &[u8], msg: &[u8], quoted: &[u8], err: i32) {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.extend_from_slice(b" ");
    m.extend_from_slice(quoted);
    if err != 0 {
        m.extend_from_slice(b": ");
        m.extend_from_slice(&errno_str(err));
    }
    m.push(b'\n');
    stderr_write(&m);
}

fn emit_try_help(prog: &[u8]) {
    // GNU prints this line WITHOUT the program-name prefix.
    let mut m = b"Try '".to_vec();
    m.extend_from_slice(prog);
    m.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&m);
}

fn stderr_write(b: &[u8]) {
    // SAFETY: write to stderr.
    unsafe {
        libc::write(libc::STDERR_FILENO, b.as_ptr() as *const _, b.len());
    }
}

fn stdout_flush_all() {
    // SAFETY: fflush(NULL) flushes all output streams.
    unsafe {
        libc::fflush(std::ptr::null_mut());
    }
}

/// The dd runtime state (C globals bundled).
pub struct Dd {
    prog: Vec<u8>,
    input_file: Vec<u8>,
    output_file: Vec<u8>,
    input_blocksize: usize,
    output_blocksize: usize,
    conversion_blocksize: usize,
    skip_records: i64,
    skip_bytes: usize,
    seek_records: i64,
    seek_bytes: usize,
    final_op_was_seek: bool,
    max_records: i64,
    max_bytes: usize,
    conversions_mask: i32,
    input_flags: i32,
    output_flags: i32,
    status_level: StatusLevel,
    translation_needed: bool,
    trans_table: [u8; 256],
    w_partial: i64,
    w_full: i64,
    r_partial: i64,
    r_full: i64,
    w_bytes: i64,
    reported_w_bytes: i64,
    start_time: i128,
    next_time: i128,
    progress_len: usize,
    input_seekable: bool,
    input_seek_errno: i32,
    input_offset: i64,
    warn_partial_read: bool,
    r_truncate: i64,
    newline_character: u8,
    space_character: u8,
    oc: usize,
    col: usize,
    pending_spaces: usize,
    i_nocache: bool,
    o_nocache: bool,
    i_nocache_eof: bool,
    o_nocache_eof: bool,
    prev_nread: isize,
    saved_byte: i32,
    // I/O buffers
    ibuf: Vec<u8>,
    obuf: Vec<u8>,
    // output fd for iwrite (stdout after fd_reopen)
    out_fd: i32,
    in_fd: i32,
    obuf_onebuf: bool,
    i_pending: i64,
    o_pending: i64,
    fullblock: bool,
    exit_status_hint: i32,
    input_file_set: bool,
    output_file_set: bool,
}

impl Dd {
    fn new(prog: Vec<u8>) -> Self {
        let mut t = [0u8; 256];
        for (i, b) in t.iter_mut().enumerate() {
            *b = i as u8;
        }
        Dd {
            prog,
            input_file: Vec::new(),
            output_file: Vec::new(),
            input_blocksize: 0,
            output_blocksize: 0,
            conversion_blocksize: 0,
            skip_records: 0,
            skip_bytes: 0,
            seek_records: 0,
            seek_bytes: 0,
            final_op_was_seek: false,
            max_records: i64::MAX,
            max_bytes: 0,
            conversions_mask: 0,
            input_flags: 0,
            output_flags: 0,
            status_level: StatusLevel::Default,
            translation_needed: false,
            trans_table: t,
            w_partial: 0,
            w_full: 0,
            r_partial: 0,
            r_full: 0,
            w_bytes: 0,
            reported_w_bytes: -1,
            start_time: 0,
            next_time: 0,
            progress_len: 0,
            input_seekable: false,
            input_seek_errno: 0,
            input_offset: 0,
            warn_partial_read: false,
            r_truncate: 0,
            newline_character: b'\n',
            space_character: b' ',
            oc: 0,
            col: 0,
            pending_spaces: 0,
            i_nocache: false,
            o_nocache: false,
            i_nocache_eof: false,
            o_nocache_eof: false,
            prev_nread: 0,
            saved_byte: -1,
            ibuf: Vec::new(),
            obuf: Vec::new(),
            out_fd: libc::STDOUT_FILENO,
            in_fd: libc::STDIN_FILENO,
            obuf_onebuf: false,
            i_pending: 0,
            o_pending: 0,
            fullblock: false,
            exit_status_hint: 0,
            input_file_set: false,
            output_file_set: false,
        }
    }

    /// process_signals(): drain pending SIGINT/SIGINFO.
    /// Returns Some(sig) if an interrupt should exit.
    fn process_signals(&mut self) -> Option<i32> {
        loop {
            let interrupt = INTERRUPT_SIGNAL.swap(0, Ordering::SeqCst);
            let infos = INFO_SIGNAL_COUNT.load(Ordering::SeqCst);
            if infos > 0 {
                // decrement one at a time like C (infos count consumed
                // one per loop iteration after print_stats).
            }
            if interrupt == 0 && infos == 0 {
                return None;
            }
            if infos > 0 {
                INFO_SIGNAL_COUNT.fetch_sub(1, Ordering::SeqCst);
            }
            if infos > 0 {
                self.print_stats(true);
            }
            if interrupt != 0 {
                return Some(interrupt);
            }
        }
    }

    /// finish_up_interrupt(): cleanup, print stats, die with signal.
    fn finish_up_interrupt(&mut self, sig: i32) -> ! {
        self.cleanup_no_stats();
        self.print_stats(false);
        // SAFETY: re-raise.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
        std::process::exit(128 + sig);
    }

    /// iread(): read with EINTR retry + signal processing +
    /// O_DIRECT EINVAL workaround + partial-read warning.
    fn iread(&mut self, size: usize) -> isize {
        let mut nread: isize;
        loop {
            if let Some(sig) = self.process_signals() {
                self.finish_up_interrupt(sig);
            }
            // SAFETY: valid fd/buf.
            nread =
                unsafe { libc::read(self.in_fd, self.ibuf.as_mut_ptr() as *mut _, size) as isize };
            let e = errno();
            if nread < 0
                && e == libc::EINVAL
                && 0 < self.prev_nread
                && (self.prev_nread as usize) < size
                && self.input_flags & libc::O_DIRECT != 0
            {
                errno_set(0);
                nread = 0;
            }
            if !(nread < 0 && e == libc::EINTR) {
                break;
            }
        }
        if nread > 0 && (nread as usize) < size {
            let _ = self.process_signals();
        }
        if nread > 0
            && self.warn_partial_read
            && 0 < self.prev_nread
            && (self.prev_nread as usize) < size
        {
            let prev = self.prev_nread;
            if self.status_level != StatusLevel::None {
                let noun = if prev == 1 {
                    b"byte".as_slice()
                } else {
                    b"bytes".as_slice()
                };
                let mut m = self.prog.clone();
                m.extend_from_slice(b": warning: partial read (");
                m.extend_from_slice(prev.to_string().as_bytes());
                m.extend_from_slice(b" ");
                m.extend_from_slice(noun);
                m.extend_from_slice(b"); suggest iflag=fullblock\n");
                stderr_write(&m);
            }
            self.warn_partial_read = false;
        }
        self.prev_nread = nread;
        nread
    }

    /// iread_fullblock(): accumulate until size or EOF/error.
    fn iread_fullblock(&mut self, size: usize) -> isize {
        let mut nread: isize = 0;
        let mut done = 0usize;
        while done < size {
            let n = self.iread_at(done, size - done);
            if n < 0 {
                return n;
            }
            if n == 0 {
                break;
            }
            nread += n;
            done += n as usize;
        }
        nread
    }

    /// iread into ibuf at offset (fullblock variant).
    fn iread_at(&mut self, off: usize, size: usize) -> isize {
        // iread reads into ibuf start; for fullblock we need offset —
        // emulate by reading into a temp then copying? GNU reads
        // directly at buf+offset. Our ibuf is a Vec; read into tail.
        let mut nread: isize;
        loop {
            if let Some(sig) = self.process_signals() {
                self.finish_up_interrupt(sig);
            }
            // SAFETY: valid fd/buf region.
            nread = unsafe {
                libc::read(self.in_fd, self.ibuf[off..].as_mut_ptr() as *mut _, size) as isize
            };
            let e = errno();
            if nread < 0
                && e == libc::EINVAL
                && 0 < self.prev_nread
                && (self.prev_nread as usize) < size
                && self.input_flags & libc::O_DIRECT != 0
            {
                errno_set(0);
                nread = 0;
            }
            if !(nread < 0 && e == libc::EINTR) {
                break;
            }
        }
        if nread > 0 && (nread as usize) < size {
            let _ = self.process_signals();
        }
        if nread > 0
            && self.warn_partial_read
            && 0 < self.prev_nread
            && (self.prev_nread as usize) < size
        {
            let prev = self.prev_nread;
            if self.status_level != StatusLevel::None {
                let noun = if prev == 1 {
                    b"byte".as_slice()
                } else {
                    b"bytes".as_slice()
                };
                let mut m = self.prog.clone();
                m.extend_from_slice(b": warning: partial read (");
                m.extend_from_slice(prev.to_string().as_bytes());
                m.extend_from_slice(b" ");
                m.extend_from_slice(noun);
                m.extend_from_slice(b"); suggest iflag=fullblock\n");
                stderr_write(&m);
            }
            self.warn_partial_read = false;
        }
        self.prev_nread = nread;
        nread
    }

    /// iwrite(): write loop with signals, sparse-seek, O_DIRECT tail.
    /// Returns bytes written (may be < size on error).
    fn iwrite(&mut self, buf_off: usize, size: usize) -> usize {
        let mut total = 0usize;
        if self.output_flags & libc::O_DIRECT != 0 && size < self.output_blocksize {
            // Turn off O_DIRECT for the final write.
            // SAFETY: fcntl.
            let old = unsafe { libc::fcntl(self.out_fd, libc::F_GETFL) };
            if old >= 0 {
                // SAFETY: fcntl.
                unsafe { libc::fcntl(self.out_fd, libc::F_SETFL, old & !libc::O_DIRECT) };
            }
            self.o_nocache_eof = true;
            self.invalidate_cache_out(0);
            self.conversions_mask |= conv::FSYNC;
        }
        while total < size {
            if let Some(sig) = self.process_signals() {
                self.finish_up_interrupt(sig);
            }
            self.final_op_was_seek = false;
            let mut nwritten: isize = 0;
            if self.conversions_mask & conv::SPARSE != 0 && self.is_nul(buf_off, size) {
                // lseek SEEK_CUR size → sparse hole.
                // SAFETY: lseek.
                let r = unsafe { libc::lseek(self.out_fd, size as i64, libc::SEEK_CUR) };
                if r < 0 {
                    self.conversions_mask &= !conv::SPARSE;
                } else {
                    self.final_op_was_seek = true;
                    nwritten = size as isize;
                }
            }
            if nwritten == 0 {
                // SAFETY: write.
                nwritten = unsafe {
                    libc::write(
                        self.out_fd,
                        self.out_slice(buf_off + total, size - total).as_ptr() as *const _,
                        size - total,
                    ) as isize
                };
            }
            if nwritten < 0 {
                let e = errno();
                if e != libc::EINTR {
                    break;
                }
            } else if nwritten == 0 {
                errno_set(libc::ENOSPC);
                break;
            } else {
                total += nwritten as usize;
            }
        }
        if self.o_nocache && total > 0 {
            self.invalidate_cache_out(total as i64);
        }
        total
    }

    /// obuf contents — aliases ibuf in single-buffer (no C_TWOBUFS)
    /// mode, where reads land directly in the output buffer.
    fn out_slice(&self, off: usize, len: usize) -> &[u8] {
        if self.obuf_onebuf {
            &self.ibuf[off..off + len]
        } else {
            &self.obuf[off..off + len]
        }
    }
    fn out_slice_mut(&mut self, off: usize, len: usize) -> &mut [u8] {
        if self.obuf_onebuf {
            &mut self.ibuf[off..off + len]
        } else {
            &mut self.obuf[off..off + len]
        }
    }

    fn is_nul(&self, off: usize, size: usize) -> bool {
        self.out_slice(off, size).iter().all(|&b| b == 0)
    }

    /// output_char macro.
    fn output_char(&mut self, c: u8) {
        self.out_slice_mut(self.oc, 1)[0] = c;
        self.oc += 1;
        if self.oc >= self.output_blocksize {
            // write_output then continue — can't use ! here.
            let nwritten = self.iwrite(0, self.output_blocksize);
            self.w_bytes += nwritten as i64;
            if nwritten != self.output_blocksize {
                let e = errno();
                prog_diag(&self.prog, b"writing to", &quoteaf(&self.output_file), e);
                if nwritten != 0 {
                    self.w_partial += 1;
                }
                self.quit(1);
            } else {
                self.w_full += 1;
            }
            self.oc = 0;
        }
    }
}

// ==================================================================
// dd.c — copy paths, skip, stats, scanargs, dd_run
// ==================================================================

impl Dd {
    /// copy_simple(): raw copy into output buffer.
    /// Reads ibuf[start..start+nread].
    fn copy_simple(&mut self, start: usize, nread_in: usize) {
        let mut start = start;
        let mut nread = nread_in;
        loop {
            let nfree = nread.min(self.output_blocksize - self.oc);
            let (a, b) = (self.oc, self.oc + nfree);
            if self.obuf_onebuf {
                // unreachable (onebuf path bypasses copy_simple)
            } else {
                self.obuf[a..b].copy_from_slice(&self.ibuf[start..start + nfree]);
            }
            nread -= nfree;
            start += nfree;
            self.oc += nfree;
            if self.oc >= self.output_blocksize {
                let nwritten = self.iwrite(0, self.output_blocksize);
                self.w_bytes += nwritten as i64;
                if nwritten != self.output_blocksize {
                    let e = errno();
                    prog_diag(&self.prog, b"writing to", &quoteaf(&self.output_file), e);
                    if nwritten != 0 {
                        self.w_partial += 1;
                    }
                    self.quit(1);
                } else {
                    self.w_full += 1;
                }
                self.oc = 0;
            }
            if nread == 0 {
                break;
            }
        }
    }

    /// copy_with_block(): conv=block. Reads ibuf[start..start+n].
    fn copy_with_block(&mut self, start: usize, n: usize) {
        for i in 0..n {
            let c = self.ibuf[start + i];
            if c == self.newline_character {
                if self.col < self.conversion_blocksize {
                    for _ in self.col..self.conversion_blocksize {
                        self.output_char(self.space_character);
                    }
                }
                self.col = 0;
            } else {
                if self.col == self.conversion_blocksize {
                    self.r_truncate += 1;
                } else if self.col < self.conversion_blocksize {
                    self.output_char(c);
                }
                self.col += 1;
            }
        }
    }

    /// copy_with_unblock(): conv=unblock. Reads ibuf[start..start+n].
    fn copy_with_unblock(&mut self, start: usize, n: usize) {
        let mut i = 0usize;
        while i < n {
            let c = self.ibuf[start + i];
            self.col += 1;
            if self.col > self.conversion_blocksize {
                self.col = 0;
                self.pending_spaces = 0;
                self.output_char(self.newline_character);
                continue; // reprocess buf[i]
            }
            if c == self.space_character {
                self.pending_spaces += 1;
            } else {
                while self.pending_spaces > 0 {
                    self.output_char(self.space_character);
                    self.pending_spaces -= 1;
                }
                self.output_char(c);
            }
            i += 1;
        }
    }

    /// translate_buffer() on ibuf[0..n].
    fn translate_ibuf(&mut self, n: usize) {
        let table = self.trans_table;
        for b in self.ibuf[..n].iter_mut() {
            *b = table[*b as usize];
        }
    }

    /// swab_buffer(): swap byte pairs with carry. Returns adjusted
    /// (start_offset_into_ibuf, nread) — ibuf has +1 spare byte.
    fn swab_buffer(&mut self, nread_in: usize) -> (usize, usize) {
        // Work on self.ibuf[0..nread_in(+1 spare)].
        let mut nread = nread_in;
        if nread == 0 {
            return (0, 0);
        }
        let prev_saved = self.saved_byte;
        if (prev_saved < 0) == (nread & 1 == 1) {
            nread -= 1;
            let c = self.ibuf[nread];
            self.saved_byte = c as i32;
        } else {
            self.saved_byte = -1;
        }
        // Move every other byte two positions toward end.
        let mut i = nread;
        while i > 1 {
            self.ibuf[i] = self.ibuf[i - 2];
            i -= 2;
        }
        if prev_saved < 0 {
            // return buf+1 → start offset 1
            (1, nread)
        } else {
            self.ibuf[1] = prev_saved as u8;
            (0, nread + 1)
        }
    }

    /// advance_input_offset().
    fn advance_input_offset(&mut self, offset: i64) {
        if self.input_offset >= 0 {
            match self.input_offset.checked_add(offset) {
                Some(v) => self.input_offset = v,
                None => self.input_offset = -1,
            }
        }
    }

    /// skip(): throw away records+bytes on fd. Returns remaining
    /// records (input) or records/bytes (output via *bytes out-param).
    fn skip(
        &mut self,
        fdesc: i32,
        file_is_input: bool,
        mut records: i64,
        blocksize: usize,
        bytes: &mut usize,
    ) -> i64 {
        let file: Vec<u8> = if file_is_input {
            self.input_file.clone()
        } else {
            self.output_file.clone()
        };
        // offset = records*blocksize + *bytes (checked)
        let offset: Option<i64> = (records as i128)
            .checked_mul(blocksize as i128)
            .and_then(|v| v.checked_add(*bytes as i128))
            .and_then(|v| i64::try_from(v).ok());
        let off = offset.unwrap_or(i64::MAX);

        errno_set(0);
        // SAFETY: lseek.
        let r = unsafe { libc::lseek(fdesc, off, libc::SEEK_CUR) };
        if r >= 0 {
            if file_is_input {
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: fstat.
                if unsafe { libc::fstat(fdesc, &mut st) } != 0 {
                    prog_diag(&self.prog, b"cannot fstat", &quoteaf(&file), errno());
                    self.quit(1);
                }
                if usable_st_size(&st)
                    && self.input_offset >= 0
                    && offset.is_some()
                    && st.st_size - self.input_offset < off
                {
                    // Skipping past EOF: full blocks not skipped + clamp.
                    records = (off - st.st_size) / blocksize as i64;
                    let adv = st.st_size - self.input_offset;
                    self.advance_input_offset(adv);
                } else {
                    records = 0;
                    self.advance_input_offset(off);
                }
            } else {
                records = 0;
                *bytes = 0;
            }
            return records;
        }
        let lseek_errno = errno();

        // File may be seekable but offset too big — try SEEK_END.
        // SAFETY: lseek.
        if unsafe { libc::lseek(fdesc, 0, libc::SEEK_END) } >= 0 {
            let err = if lseek_errno != 0 {
                lseek_errno
            } else {
                libc::EOVERFLOW
            };
            let msg: &[u8] = if file_is_input {
                b"cannot skip"
            } else {
                b"cannot seek"
            };
            prog_diag(&self.prog, msg, &quote_shell_n(&file), err);
            self.quit(1);
        }

        // Read fallback.
        loop {
            let want = if records != 0 { blocksize } else { *bytes };
            if want == 0 {
                break;
            }
            let n = self.skip_read(fdesc, want);
            if n < 0 {
                if file_is_input {
                    let e = errno();
                    prog_diag(&self.prog, b"error reading", &quoteaf(&file), e);
                    if self.conversions_mask & conv::NOERROR != 0 {
                        self.print_stats(false);
                    }
                } else {
                    prog_diag(
                        &self.prog,
                        b"cannot seek",
                        &quote_shell_n(&file),
                        lseek_errno,
                    );
                }
                self.quit(1);
            }
            if n == 0 {
                break;
            }
            if file_is_input {
                self.advance_input_offset(n as i64);
            }
            if records != 0 {
                records -= 1;
            } else {
                *bytes = 0;
            }
            if records == 0 && *bytes == 0 {
                break;
            }
        }
        records
    }

    /// skip's read: like iread_fnc but on arbitrary fd into scratch.
    /// Honors iflag=fullblock accumulation.
    fn skip_read(&mut self, fd: i32, size: usize) -> isize {
        let mut buf = vec![0u8; size.max(1)];
        if self.fullblock {
            let mut done = 0usize;
            while done < size {
                // SAFETY: read.
                let n = unsafe {
                    libc::read(fd, buf[done..].as_mut_ptr() as *mut _, size - done) as isize
                };
                if let Some(sig) = self.process_signals() {
                    self.finish_up_interrupt(sig);
                }
                let e = errno();
                if n < 0 && e == libc::EINTR {
                    continue;
                }
                if n <= 0 {
                    return n;
                }
                done += n as usize;
            }
            done as isize
        } else {
            loop {
                if let Some(sig) = self.process_signals() {
                    self.finish_up_interrupt(sig);
                }
                // SAFETY: read into scratch.
                let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, size) as isize };
                let e = errno();
                if !(n < 0 && e == libc::EINTR) {
                    return n;
                }
            }
        }
    }

    /// advance_input_after_read_error().
    fn advance_input_after_read_error(&mut self, nbytes: usize) -> bool {
        if !self.input_seekable {
            if self.input_seek_errno == libc::ESPIPE {
                return true;
            }
            errno_set(self.input_seek_errno);
        } else {
            self.advance_input_offset(nbytes as i64);
            if self.input_offset < 0 {
                prog_diag(
                    &self.prog,
                    b"offset overflow while reading file",
                    &quoteaf(&self.input_file),
                    0,
                );
                return false;
            }
            // SAFETY: lseek CUR.
            let offset = unsafe { libc::lseek(self.in_fd, 0, libc::SEEK_CUR) };
            if offset >= 0 {
                if offset as i64 == self.input_offset {
                    return true;
                }
                let diff = self.input_offset - offset as i64;
                if !(0 <= diff && diff <= nbytes as i64) && self.status_level != StatusLevel::None {
                    prog_diag(
                        &self.prog,
                        b"warning: invalid file offset after failed read",
                        b"",
                        0,
                    );
                }
                // SAFETY: lseek.
                if unsafe { libc::lseek(self.in_fd, diff, libc::SEEK_CUR) } >= 0 {
                    return true;
                }
                if errno() == 0 {
                    prog_diag(
                        &self.prog,
                        b"cannot work around kernel bug after all",
                        b"",
                        0,
                    );
                }
            }
        }
        prog_diag(
            &self.prog,
            b"cannot seek",
            &quote_shell_n(&self.input_file),
            errno(),
        );
        false
    }

    /// print_xfer_stats(progress_time: Option<ns>) — stderr stats line.
    #[allow(unused_assignments)]
    fn print_xfer_stats(&mut self, progress: bool) {
        let now = hrxtime();
        let w = self.w_bytes as u64;
        let si = human_readable(w, HUMAN_OPTS, 1, 1);
        let iec = human_readable(w, HUMAN_OPTS | HUMAN_BASE_1024, 1, 1);

        // bytes/sec via float path: from=1e9,to=delta_xtime.
        let mut bps = Vec::new();
        if self.start_time < now {
            let delta_xt = (now - self.start_time) as u64;
            bps = human_readable(w, HUMAN_OPTS, 1_000_000_000, delta_xt.max(1));
            bps.extend_from_slice(b"/s");
        } else {
            bps = b"Infinity B/s".to_vec();
        }

        let delta_s = if self.start_time < now {
            (now - self.start_time) as f64 / 1e9
        } else {
            0.0
        };
        let delta_buf = if progress {
            format!("{:.0} s", delta_s).into_bytes()
        } else {
            format_g(delta_s)
                .into_iter()
                .chain(b" s".iter().copied())
                .collect::<Vec<u8>>()
        };

        // Choose among 3 format forms by "abbreviation_lacks_prefix"
        // = penultimate byte of the human string is ' '.
        let lacks = |s: &[u8]| s.len() >= 2 && s[s.len() - 2] == b' ';
        let mut m = Vec::new();
        if progress {
            m.push(b'\r');
        }
        if lacks(&si) {
            // "%jd byte(s) copied, %s, %s"
            m.extend_from_slice(self.w_bytes.to_string().as_bytes());
            m.extend_from_slice(if self.w_bytes == 1 {
                b" byte copied, "
            } else {
                b" bytes copied, "
            });
            m.extend_from_slice(&delta_buf);
            m.extend_from_slice(b", ");
            m.extend_from_slice(&bps);
        } else if lacks(&iec) {
            m.extend_from_slice(self.w_bytes.to_string().as_bytes());
            m.extend_from_slice(b" bytes (");
            m.extend_from_slice(&si);
            m.extend_from_slice(b") copied, ");
            m.extend_from_slice(&delta_buf);
            m.extend_from_slice(b", ");
            m.extend_from_slice(&bps);
        } else {
            m.extend_from_slice(self.w_bytes.to_string().as_bytes());
            m.extend_from_slice(b" bytes (");
            m.extend_from_slice(&si);
            m.extend_from_slice(b", ");
            m.extend_from_slice(&iec);
            m.extend_from_slice(b") copied, ");
            m.extend_from_slice(&delta_buf);
            m.extend_from_slice(b", ");
            m.extend_from_slice(&bps);
        }
        stderr_write(&m);
        if progress {
            // pad/erase handled approximately: GNU tracks progress_len.
            if self.progress_len > m.len() - 1 {
                let pad = self.progress_len - (m.len() - 1);
                stderr_write(&vec![b' '; pad]);
            }
            self.progress_len = m.len() - 1;
        } else {
            stderr_write(b"\n");
        }
        self.reported_w_bytes = self.w_bytes;
    }

    /// print_stats(): records-in/out + optional xfer.
    fn print_stats(&mut self, _progress_mode: bool) {
        if self.status_level == StatusLevel::None {
            return;
        }
        if self.progress_len > 0 {
            stderr_write(b"\n");
            self.progress_len = 0;
        }
        let mut m = Vec::new();
        m.extend_from_slice(self.r_full.to_string().as_bytes());
        m.push(b'+');
        m.extend_from_slice(self.r_partial.to_string().as_bytes());
        m.extend_from_slice(b" records in\n");
        m.extend_from_slice(self.w_full.to_string().as_bytes());
        m.push(b'+');
        m.extend_from_slice(self.w_partial.to_string().as_bytes());
        m.extend_from_slice(b" records out\n");
        stderr_write(&m);
        if self.r_truncate != 0 {
            let n = self.r_truncate;
            let mut t = n.to_string().into_bytes();
            t.extend_from_slice(if n == 1 {
                b" truncated record\n"
            } else {
                b" truncated records\n"
            });
            stderr_write(&t);
        }
        if self.status_level == StatusLevel::Noxfer {
            return;
        }
        self.print_xfer_stats(false);
    }

    /// quit(code): finish_up + exit.
    pub fn quit(&mut self, code: i32) -> ! {
        self.finish_up();
        std::process::exit(code);
    }

    /// finish_up(): process signals, cleanup (sync+close), stats.
    fn finish_up(&mut self) {
        if let Some(sig) = self.process_signals() {
            // cleanup then re-raise.
            self.cleanup_no_stats();
            // SAFETY: raise.
            unsafe {
                libc::signal(sig, libc::SIG_DFL);
                libc::raise(sig);
            }
            std::process::exit(128 + sig);
        }
        self.cleanup_no_stats();
        self.print_stats(false);
    }

    /// cleanup(): sync output + close stdin/stdout (unless interrupted).
    fn cleanup_no_stats(&mut self) {
        if INTERRUPT_SIGNAL.load(Ordering::SeqCst) == 0 {
            let st = self.synchronize_output();
            if st != 0 {
                std::process::exit(st);
            }
        }
        // GNU iclose()s stdin/stdout here; the process exits immediately
        // afterwards so the close is unobservable — skip it so the
        // library entry point stays usable in-process (tests).
        let _ = (self.in_fd, self.out_fd);
    }

    /// synchronize_output(): fdatasync/fsync per conversions_mask.
    fn synchronize_output(&mut self) -> i32 {
        let mut exit_status = 0;
        let mut mask = self.conversions_mask;
        self.conversions_mask &= !(conv::FDATASYNC | conv::FSYNC);
        if mask & conv::FDATASYNC != 0 {
            // SAFETY: fdatasync.
            let r = unsafe { libc::fdatasync(self.out_fd) };
            if r != 0 {
                let e = errno();
                if e != libc::ENOSYS && e != libc::EINVAL {
                    prog_diag(
                        &self.prog,
                        b"fdatasync failed for",
                        &quoteaf(&self.output_file),
                        e,
                    );
                    exit_status = 1;
                }
                mask |= conv::FSYNC;
            }
        }
        if mask & conv::FSYNC != 0 {
            // SAFETY: fsync.
            let r = unsafe { libc::fsync(self.out_fd) };
            if r != 0 {
                prog_diag(
                    &self.prog,
                    b"fsync failed for",
                    &quoteaf(&self.output_file),
                    errno(),
                );
                return 1;
            }
        }
        exit_status
    }
}

const HUMAN_OPTS: i32 =
    HUMAN_AUTOSCALE | HUMAN_ROUND_TO_NEAREST | HUMAN_SPACE_BEFORE_UNIT | HUMAN_SI | HUMAN_B;

/// quote_n(0/1) helpers for the "0x" zero-multiplier warning.
fn quote_n_local(n: usize, s: &[u8]) -> Vec<u8> {
    let _ = n;
    quote_locale(s)
}

/// quotef-style for skip diagnostics (C uses quotef = shell-ish).
fn quote_shell_n(name: &[u8]) -> Vec<u8> {
    quote_shell(name)
}

impl Dd {
    /// invalidate_cache(): posix_fadvise DONTNEED for the read/written
    /// region (nocache/nocache_eof). Best-effort like GNU.
    fn invalidate_cache_out(&mut self, len: i64) {
        self.invalidate_cache(self.out_fd, false, len);
    }

    fn invalidate_cache(&mut self, fd: i32, is_in: bool, len: i64) {
        // io_blksize bookkeeping (pending bytes since last fadvise) is
        // an unobservable fadvise-granularity detail; track the same
        // rounded window GNU computes (io_blksize rounded to
        // IO_BUFSIZE=128KiB chunks) but simply advise the active span.
        const IO_BUFSIZE: i64 = 131072;
        let (nocache, eof) = if is_in {
            (self.i_nocache, self.i_nocache_eof)
        } else {
            (self.o_nocache, self.o_nocache_eof)
        };
        if !(nocache || eof) {
            return;
        }
        if len == 0 && !eof && !nocache {
            return;
        }
        let offset = if is_in {
            if self.input_seekable {
                self.input_offset
            } else {
                -1
            }
        } else {
            // SAFETY: lseek.
            unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) }
        };
        if offset < 0 {
            return;
        }
        let adv_len = if len <= 0 { 0 } else { len };
        // SAFETY: posix_fadvise.
        unsafe {
            libc::posix_fadvise(fd, offset, adv_len, libc::POSIX_FADV_DONTNEED);
        }
        let _ = IO_BUFSIZE;
        if is_in {
            self.i_pending = 0;
        } else {
            self.o_pending = 0;
        }
    }

    /// set_fd_flags(): apply O_* flags via fcntl, with
    /// O_DIRECTORY/O_NOLINKS verification.
    fn set_fd_flags(&self, fd: i32, add_flags: i32, name: &[u8]) -> Result<(), i32> {
        let _add_all = add_flags;
        let add = add_flags & !PRIVATE_FLAG_BITS & !(libc::O_NOCTTY | libc::O_NOFOLLOW);
        let _ = name;
        if add == 0 {
            return Ok(());
        }
        // SAFETY: fcntl.
        let old = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if old < 0 {
            return Err(errno());
        }
        let mut new = old | add;
        if new & (libc::O_DIRECTORY | O_NOLINKS) != 0 {
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: fstat.
            if unsafe { libc::fstat(fd, &mut st) } != 0 {
                return Err(errno());
            }
            if new & libc::O_DIRECTORY != 0 && (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                errno_set(libc::ENOTDIR);
                return Err(libc::ENOTDIR);
            }
            if new & O_NOLINKS != 0 && st.st_nlink > 1 {
                errno_set(libc::EMLINK);
                return Err(libc::EMLINK);
            }
            new &= !(libc::O_DIRECTORY | O_NOLINKS);
        }
        if old != new {
            // SAFETY: fcntl.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, new) } != 0 {
                return Err(errno());
            }
        }
        Ok(())
    }

    /// apply_translations(): build trans_table + charset chars.
    fn apply_translations(&mut self) {
        if self.conversions_mask & conv::ASCII != 0 {
            self.translate_charset(&EBCDIC_TO_ASCII);
        }
        if self.conversions_mask & conv::UCASE != 0 {
            for b in self.trans_table.iter_mut() {
                // toupper ASCII
                *b = if b.is_ascii_lowercase() { *b - 32 } else { *b };
            }
            self.translation_needed = true;
        } else if self.conversions_mask & conv::LCASE != 0 {
            for b in self.trans_table.iter_mut() {
                *b = if b.is_ascii_uppercase() { *b + 32 } else { *b };
            }
            self.translation_needed = true;
        }
        if self.conversions_mask & conv::EBCDIC != 0 {
            self.translate_charset(&ASCII_TO_EBCDIC);
            self.newline_character = ASCII_TO_EBCDIC[b'\n' as usize];
            self.space_character = ASCII_TO_EBCDIC[b' ' as usize];
        } else if self.conversions_mask & conv::IBM != 0 {
            self.translate_charset(&ASCII_TO_IBM);
            self.newline_character = ASCII_TO_IBM[b'\n' as usize];
            self.space_character = ASCII_TO_IBM[b' ' as usize];
        }
    }

    fn translate_charset(&mut self, new_trans: &[u8; 256]) {
        for i in 0..256 {
            self.trans_table[i] = new_trans[self.trans_table[i] as usize];
        }
        self.translation_needed = true;
    }

    /// alloc_ibuf/alloc_obuf.
    fn alloc_ibuf(&mut self) {
        if !self.ibuf.is_empty() {
            return;
        }
        let extra = usize::from(self.conversions_mask & conv::SWAB != 0);
        self.ibuf = vec![0u8; self.input_blocksize + extra];
    }
    fn alloc_obuf(&mut self) {
        if !self.obuf.is_empty() {
            return;
        }
        if self.conversions_mask & conv::TWOBUFS != 0 {
            self.obuf = vec![0u8; self.output_blocksize];
        } else {
            self.alloc_ibuf();
            // obuf aliases ibuf in C; we keep them separate but copy
            // semantics are identical since writes go through obuf.
            // To keep single-buffer semantics (partial-block writes of
            // just-read data), mirror: use ibuf as obuf by tracking.
            self.obuf_onebuf = true;
            self.obuf = Vec::new(); // sentinel: use ibuf
        }
    }
}

// ==================================================================
// dd.c — operand parsing, dd_copy, dd_run
// ==================================================================

/// operand_matches(operand, name, delim): operand is NAME followed by
/// delim or NUL.
fn operand_matches(operand: &[u8], name: &str, delim: u8) -> bool {
    let nb = name.as_bytes();
    operand.len() >= nb.len()
        && &operand[..nb.len()] == nb
        && (operand.len() == nb.len() || operand[nb.len()] == delim)
}

fn operand_is(operand: &[u8], name: &str) -> bool {
    operand_matches(operand, name, b'=')
}

/// parse_symbols(): comma list → flags. `exclusive` → last wins
/// (status=). Entries with value==0 never match (GNU skips them).
/// On unknown symbol: diagnose + usage failure.
fn parse_symbols(
    prog: &[u8],
    val: &[u8],
    table: &[SymVal],
    exclusive: bool,
    error_msgid: &[u8],
) -> Result<i32, i32> {
    let mut value = 0i32;
    let mut strslice = val;
    loop {
        let strcomma = strslice.iter().position(|&c| c == b',');
        let token_end = strcomma.unwrap_or(strslice.len());
        let mut found: Option<&SymVal> = None;
        for entry in table {
            // match token against entry->symbol with ',' delim;
            // skip entries whose value is 0.
            if entry.value != 0
                && operand_matches(&strslice[..token_end], entry.name, b',')
                && &strslice[..token_end] == entry.name.as_bytes()
            {
                found = Some(entry);
                break;
            }
        }
        // GNU matches the whole remaining str against symbol+delim —
        // i.e. token must equal symbol exactly (symbol can't contain
        // ','). Simplify: token == name.
        if found.is_none() {
            for entry in table {
                if entry.value != 0 && &strslice[..token_end] == entry.name.as_bytes() {
                    found = Some(entry);
                    break;
                }
            }
        }
        let entry = match found {
            Some(e) => e,
            None => {
                // diagnose "%s: %s" with locale_quoting_style of token.
                let mut m = prog.to_vec();
                m.extend_from_slice(b": ");
                m.extend_from_slice(error_msgid);
                m.extend_from_slice(b": ");
                m.extend_from_slice(&quote_locale(&strslice[..token_end]));
                m.push(b'\n');
                stderr_write(&m);
                emit_try_help(prog);
                return Err(1);
            }
        };
        if exclusive {
            value = entry.value;
        } else {
            value |= entry.value;
        }
        match strcomma {
            None => break,
            Some(p) => strslice = &strslice[p + 1..],
        }
    }
    Ok(value)
}

/// parse_integer(): dd's recursive-suffix integer parse.
/// Returns (value, invalid_err_bits). err bits: 0 ok, 1 overflow,
/// 2 invalid, 4 invalid-suffix (mapped like gnulib strtol_error).
fn parse_integer_dd(s: &[u8]) -> (i64, u8) {
    let indeterminate: i64 = i64::MIN; // marker; callers check err
    let (n, e, sufpos) = xstrtoumax_dd(s);
    let invalid = e;
    let result: i64;

    let suffix = &s[sufpos.min(s.len())..];
    // B-suffix rule: INVALID_SUFFIX_CHAR + suffix starts 'B' + not
    // preceded by 'B' → consume it.
    let mut invalid_eff = invalid;
    let mut suf = suffix;
    if (invalid_eff & !LONGINT_OVERFLOW) == LONGINT_INVALID_SUFFIX_CHAR
        && !suf.is_empty()
        && suf[0] == b'B'
        && sufpos > 0
        && s[sufpos - 1] != b'B'
    {
        suf = &suf[1..];
        if suf.is_empty() {
            invalid_eff &= !LONGINT_INVALID_SUFFIX_CHAR;
        }
    }

    if (invalid_eff & !LONGINT_OVERFLOW) == LONGINT_INVALID_SUFFIX_CHAR
        && !suf.is_empty()
        && suf[0] == b'x'
    {
        let (o, f) = parse_integer_dd(&suf[1..]);
        if (f & !LONGINT_OVERFLOW) != 0 {
            invalid_eff = f;
            result = indeterminate;
        } else {
            // n * o with overflow checks
            let prod = n.checked_mul(o as u128);
            let overflow_bits = (invalid_eff | f) & LONGINT_OVERFLOW != 0;
            match prod {
                Some(p) if p <= i64::MAX as u128 => {
                    result = p as i64;
                    if result == 0 && s.starts_with(b"0x") {
                        // warning: "0x is a zero multiplier; use 00x"
                        let mut m = prog_diag_buf();
                        let _ = &mut m;
                        // emitted by caller via flag — print here needs
                        // prog; handled in scanargs via WARN_ZERO_MULT.
                        ZERO_MULT_WARN.store(1, Ordering::SeqCst);
                    }
                    invalid_eff = 0;
                }
                _ => {
                    invalid_eff = LONGINT_OVERFLOW;
                    result = i64::MAX;
                }
            }
            let _ = overflow_bits;
        }
    } else if n <= i64::MAX as u128 {
        result = n as i64;
    } else {
        invalid_eff = LONGINT_OVERFLOW;
        result = i64::MAX;
    }
    let _ = invalid;
    (result, invalid_eff)
}

static ZERO_MULT_WARN: AtomicI32 = AtomicI32::new(0);

fn prog_diag_buf() -> Vec<u8> {
    Vec::new()
}

/// usable_st_size(): regular file (shm objects appear as regular on
/// Linux).
fn usable_st_size(st: &libc::stat) -> bool {
    (st.st_mode & libc::S_IFMT) == libc::S_IFREG
}

/// scanargs(): parse OPERAND=VALUE arguments.
#[allow(unused_assignments)]
fn scanargs(prog: &[u8], dd: &mut Dd, args: &[Vec<u8>]) -> Result<(), i32> {
    let mut blocksize: i64 = 0;
    let mut count: i64 = i64::MAX;
    let mut skip: i64 = 0;
    let mut seek: i64 = 0;
    let mut count_b = false;
    let mut skip_b = false;
    let mut seek_b = false;
    // max_blocksize = min(IDX_MAX-1, SSIZE_MAX, OFF_T_MAX) — on
    // 64-bit Linux all are huge; use i64::MAX.
    const MAX_BLOCKSIZE: i64 = i64::MAX;

    macro_rules! bad_num {
        ($val:expr, $overflow:expr) => {{
            let mut m = prog.to_vec();
            m.extend_from_slice(b": invalid number: ");
            m.extend_from_slice(&quoteaf($val));
            if $overflow {
                m.extend_from_slice(b": ");
                m.extend_from_slice(&errno_str(libc::EOVERFLOW));
            }
            m.push(b'\n');
            stderr_write(&m);
            return Err(1);
        }};
    }

    for arg in args {
        let eq = arg.iter().position(|&c| c == b'=');
        let (name, val) = match eq {
            None => {
                let mut m = prog.to_vec();
                m.extend_from_slice(b": unrecognized operand ");
                m.extend_from_slice(&quoteaf(arg));
                m.push(b'\n');
                stderr_write(&m);
                emit_try_help(prog);
                return Err(1);
            }
            Some(p) => (&arg[..p], &arg[p + 1..]),
        };

        if operand_is(name, "if") {
            dd.input_file = val.to_vec();
            dd.input_file_set = true;
            continue;
        }
        if operand_is(name, "of") {
            dd.output_file = val.to_vec();
            dd.output_file_set = true;
            continue;
        }
        if operand_is(name, "conv") {
            {
                let v = parse_symbols(prog, val, CONVERSIONS, false, b"invalid conversion")?;
                dd.conversions_mask |= v
            }
            continue;
        }
        if operand_is(name, "iflag") {
            {
                let v = parse_symbols(prog, val, FLAGS, false, b"invalid input flag")?;
                dd.input_flags |= v
            }
            continue;
        }
        if operand_is(name, "oflag") {
            {
                let v = parse_symbols(prog, val, FLAGS, false, b"invalid output flag")?;
                dd.output_flags |= v
            }
            continue;
        }
        if operand_is(name, "status") {
            let v = parse_symbols(prog, val, STATUSES, true, b"invalid status level")?;
            dd.status_level = match v {
                1 => StatusLevel::None,
                2 => StatusLevel::Noxfer,
                3 => StatusLevel::Progress,
                _ => StatusLevel::Default,
            };
            continue;
        }

        // Numeric operands.
        let (n, invalid) = parse_integer_dd(val);
        if ZERO_MULT_WARN.swap(0, Ordering::SeqCst) != 0 {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": warning: ");
            m.extend_from_slice(&quote_n_local(0, b"0x"));
            m.extend_from_slice(b" is a zero multiplier; use ");
            m.extend_from_slice(&quote_n_local(1, b"00x"));
            m.extend_from_slice(b" if that is intended\n");
            stderr_write(&m);
        }
        let has_b = val.contains(&b'B');
        let mut invalid_eff = invalid;
        let mut n_min = 0i64;
        let mut n_max = i64::MAX;
        let mut kind = 0u8; // 1=ibs 2=obs 3=bs 4=cbs 5=skip 6=seek 7=count
        if operand_is(name, "ibs") {
            kind = 1;
            n_min = 1;
            n_max = MAX_BLOCKSIZE;
        } else if operand_is(name, "obs") {
            kind = 2;
            n_min = 1;
            n_max = MAX_BLOCKSIZE;
        } else if operand_is(name, "bs") {
            kind = 3;
            n_min = 1;
            n_max = MAX_BLOCKSIZE;
        } else if operand_is(name, "cbs") {
            kind = 4;
            n_min = 1;
            n_max = i64::MAX; // min(SIZE_MAX, IDX_MAX)
        } else if operand_is(name, "skip") || operand_is(name, "iseek") {
            kind = 5;
        } else if operand_is(name_starts_o(name), "seek") {
            kind = 6;
        } else if operand_is(name, "count") {
            kind = 7;
        } else {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": unrecognized operand ");
            m.extend_from_slice(&quoteaf(arg));
            m.push(b'\n');
            stderr_write(&m);
            emit_try_help(prog);
            return Err(1);
        }

        if n < n_min {
            invalid_eff = LONGINT_INVALID;
        } else if n_max < n {
            invalid_eff = LONGINT_OVERFLOW;
        }
        if invalid_eff != 0 {
            bad_num!(val, invalid_eff == LONGINT_OVERFLOW);
        }

        match kind {
            1 => dd.input_blocksize = n as usize,
            2 => dd.output_blocksize = n as usize,
            3 => blocksize = n,
            4 => dd.conversion_blocksize = n as usize,
            5 => {
                skip = n;
                skip_b = has_b;
            }
            6 => {
                seek = n;
                seek_b = has_b;
            }
            _ => {
                count = n;
                count_b = has_b;
            }
        }
    }

    if ZERO_MULT_WARN.swap(0, Ordering::SeqCst) != 0 {
        let mut m = prog.to_vec();
        m.extend_from_slice(b": warning: ");
        m.extend_from_slice(&quote_n_local(0, b"0x"));
        m.extend_from_slice(b" is a zero multiplier; use ");
        m.extend_from_slice(&quote_n_local(1, b"00x"));
        m.extend_from_slice(b" if that is intended\n");
        stderr_write(&m);
    }

    if blocksize != 0 {
        dd.input_blocksize = blocksize as usize;
        dd.output_blocksize = blocksize as usize;
    } else {
        dd.conversions_mask |= conv::TWOBUFS;
    }
    if dd.input_blocksize == 0 {
        dd.input_blocksize = DEFAULT_BLOCKSIZE;
    }
    if dd.output_blocksize == 0 {
        dd.output_blocksize = DEFAULT_BLOCKSIZE;
    }
    if dd.conversion_blocksize == 0 {
        dd.conversions_mask &= !(conv::BLOCK | conv::UNBLOCK);
    }
    if dd.input_flags & (libc::O_DSYNC | libc::O_SYNC) != 0 {
        dd.input_flags |= libc::O_RSYNC;
    }
    if dd.output_flags & O_FULLBLOCK != 0 {
        let mut m = prog.to_vec();
        m.extend_from_slice(b": invalid output flag: ");
        m.extend_from_slice(&quote_locale(b"fullblock"));
        m.push(b'\n');
        stderr_write(&m);
        emit_try_help(prog);
        return Err(1);
    }
    if skip_b {
        dd.input_flags |= O_SKIP_BYTES;
    }
    if dd.input_flags & O_SKIP_BYTES != 0 && skip != 0 {
        dd.skip_records = skip / dd.input_blocksize as i64;
        dd.skip_bytes = (skip % dd.input_blocksize as i64) as usize;
    } else if skip != 0 {
        dd.skip_records = skip;
    }
    if count_b {
        dd.input_flags |= O_COUNT_BYTES;
    }
    if dd.input_flags & O_COUNT_BYTES != 0 && count != i64::MAX {
        dd.max_records = count / dd.input_blocksize as i64;
        dd.max_bytes = (count % dd.input_blocksize as i64) as usize;
    } else if count != i64::MAX {
        dd.max_records = count;
    }
    if seek_b {
        dd.output_flags |= O_SEEK_BYTES;
    }
    if dd.output_flags & O_SEEK_BYTES != 0 && seek != 0 {
        dd.seek_records = seek / dd.output_blocksize as i64;
        dd.seek_bytes = (seek % dd.output_blocksize as i64) as usize;
    } else if seek != 0 {
        dd.seek_records = seek;
    }
    dd.warn_partial_read = dd.conversions_mask & conv::TWOBUFS == 0
        && dd.input_flags & O_FULLBLOCK == 0
        && (dd.skip_records != 0
            || (0 < dd.max_records && dd.max_records < i64::MAX)
            || (dd.input_flags | dd.output_flags) & libc::O_DIRECT != 0);
    dd.fullblock = dd.input_flags & O_FULLBLOCK != 0;
    dd.input_flags &= !O_FULLBLOCK;

    if (dd.conversions_mask & (conv::ASCII | conv::EBCDIC | conv::IBM)).count_ones() > 1 {
        {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": cannot combine any two of {ascii,ebcdic,ibm}\n");
            stderr_write(&m);
        }
        return Err(1);
    }
    if (dd.conversions_mask & (conv::BLOCK | conv::UNBLOCK)).count_ones() > 1 {
        {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": cannot combine block and unblock\n");
            stderr_write(&m);
        }
        return Err(1);
    }
    if (dd.conversions_mask & (conv::LCASE | conv::UCASE)).count_ones() > 1 {
        {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": cannot combine lcase and ucase\n");
            stderr_write(&m);
        }
        return Err(1);
    }
    if (dd.conversions_mask & (conv::EXCL | conv::NOCREAT)).count_ones() > 1 {
        {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": cannot combine excl and nocreat\n");
            stderr_write(&m);
        }
        return Err(1);
    }
    if (dd.input_flags & (libc::O_DIRECT | O_NOCACHE)).count_ones() > 1
        || (dd.output_flags & (libc::O_DIRECT | O_NOCACHE)).count_ones() > 1
    {
        {
            let mut m = prog.to_vec();
            m.extend_from_slice(b": cannot combine direct and nocache\n");
            stderr_write(&m);
        }
        return Err(1);
    }
    if dd.input_flags & O_NOCACHE != 0 {
        dd.i_nocache = true;
        dd.i_nocache_eof = dd.max_records == 0 && dd.max_bytes == 0;
        dd.input_flags &= !O_NOCACHE;
    }
    if dd.output_flags & O_NOCACHE != 0 {
        dd.o_nocache = true;
        dd.o_nocache_eof = dd.max_records == 0 && dd.max_bytes == 0;
        dd.output_flags &= !O_NOCACHE;
    }
    Ok(())
}

/// name+1 when it starts with 'o' (oseek→seek), else name.
fn name_starts_o(name: &[u8]) -> &[u8] {
    if name.first() == Some(&b'o') {
        &name[1..]
    } else {
        name
    }
}

impl Dd {
    /// iread_fnc dispatch honoring iflag=fullblock.
    fn iread_fnc(&mut self, size: usize) -> isize {
        if self.fullblock {
            self.iread_fullblock(size)
        } else {
            self.iread(size)
        }
    }

    /// dd_copy(): the main copy loop. Returns exit status.
    fn dd_copy(&mut self) -> i32 {
        let mut exit_status = 0i32;
        let mut partread: usize = 0;

        // Input skip.
        if self.skip_records != 0 || self.skip_bytes != 0 {
            // us_bytes = skip_records*ibs + skip_bytes (checked)
            let us_bytes: Option<i64> = (self.skip_records as i128)
                .checked_mul(self.input_blocksize as i128)
                .and_then(|v| v.checked_add(self.skip_bytes as i128))
                .and_then(|v| i64::try_from(v).ok());
            let input_offset0 = self.input_offset;
            let mut skip_bytes_mut = self.skip_bytes;
            let us_blocks = self.skip(
                self.in_fd,
                true,
                self.skip_records,
                self.input_blocksize,
                &mut skip_bytes_mut,
            );
            let unsatisfied = us_blocks != 0
                || (self.input_offset >= 0
                    && (us_bytes.is_none()
                        || us_bytes.unwrap() != self.input_offset - input_offset0));
            if unsatisfied && self.status_level != StatusLevel::None {
                let mut m = self.prog.clone();
                m.extend_from_slice(b": ");
                m.extend_from_slice(&quote_locale(self.input_file.clone().as_slice()));
                // GNU: "%s: cannot skip to specified offset", quotef(file)
                let mut m2 = self.prog.clone();
                m2.extend_from_slice(b": ");
                m2.extend_from_slice(&quote_shell_n(&self.input_file));
                m2.extend_from_slice(b": cannot skip to specified offset\n");
                let _ = m;
                stderr_write(&m2);
            }
        }

        // Output seek.
        if self.seek_records != 0 || self.seek_bytes != 0 {
            let mut bytes = self.seek_bytes;
            let write_records = self.skip(
                self.out_fd,
                false,
                self.seek_records,
                self.output_blocksize,
                &mut bytes,
            );
            if write_records != 0 || bytes != 0 {
                // memset obuf 0 for write_records?obs:bytes
                let size = if write_records != 0 {
                    self.output_blocksize
                } else {
                    bytes
                };
                let zeros = vec![0u8; size];
                let mut wr = write_records;
                let mut by = bytes;
                loop {
                    let sz = if wr != 0 { self.output_blocksize } else { by };
                    let nwritten = self.iwrite_buf(&zeros[..sz]);
                    self.w_bytes += nwritten as i64;
                    if nwritten != sz {
                        let e = errno();
                        prog_diag(&self.prog, b"error writing", &quoteaf(&self.output_file), e);
                        self.quit(1);
                    }
                    if wr != 0 {
                        wr -= 1;
                    } else {
                        by = 0;
                    }
                    if wr == 0 && by == 0 {
                        break;
                    }
                }
            }
        }

        if self.max_records == 0 && self.max_bytes == 0 {
            return exit_status;
        }

        self.alloc_ibuf();
        self.alloc_obuf();
        self.saved_byte = -1;

        loop {
            if self.status_level == StatusLevel::Progress {
                let progress_time = hrxtime();
                if self.next_time <= progress_time {
                    self.print_xfer_stats(true);
                    self.next_time += 1_000_000_000; // XTIME_PRECISION
                }
            }

            if self.r_partial + self.r_full >= self.max_records + i64::from(self.max_bytes != 0) {
                break;
            }

            // conv=sync + conv=noerror: pre-zero the input buffer.
            if self.conversions_mask & conv::SYNC != 0 && self.conversions_mask & conv::NOERROR != 0
            {
                let fill = if self.conversions_mask & (conv::BLOCK | conv::UNBLOCK) != 0 {
                    b' '
                } else {
                    0
                };
                for b in self.ibuf[..self.input_blocksize].iter_mut() {
                    *b = fill;
                }
            }

            let nread: isize = if self.r_partial + self.r_full >= self.max_records {
                self.iread_fnc_into(self.max_bytes)
            } else {
                self.iread_fnc(self.input_blocksize)
            };

            if nread > 0 {
                self.advance_input_offset(nread as i64);
                if self.i_nocache {
                    self.invalidate_cache(self.in_fd, true, nread as i64);
                }
            } else if nread == 0 {
                self.i_nocache_eof |= self.i_nocache;
                self.o_nocache_eof |= self.o_nocache && self.conversions_mask & conv::NOTRUNC == 0;
                break;
            } else {
                if self.conversions_mask & conv::NOERROR == 0
                    || self.status_level != StatusLevel::None
                {
                    let e = errno();
                    prog_diag(&self.prog, b"error reading", &quoteaf(&self.input_file), e);
                }
                if self.conversions_mask & conv::NOERROR != 0 {
                    self.print_stats(false);
                    let bad_portion = self.input_blocksize - partread;
                    self.invalidate_cache(self.in_fd, true, bad_portion as i64);
                    if !self.advance_input_after_read_error(bad_portion) {
                        exit_status = 1;
                        self.input_seekable = false;
                        self.input_seek_errno = libc::ESPIPE;
                    }
                    if self.conversions_mask & conv::SYNC != 0 && partread == 0 {
                        // nread = 0 → treat as zero-length read padded below
                        // emulate: continue processing with nread=0 →
                        // falls into partial-block pad path.
                        // GNU sets nread=0 then proceeds to padding.
                        // Our flow: handle inline.
                        // fallthrough marker
                        // (handled by nread_pad flag)
                        // -- emulate by setting a flag
                        // Simplest: treat like nread==0 but don't break:
                        // do the padding then continue loop.
                        // We'll set nread_pad = true.
                        // -- inline below
                        // (see nread_pad)
                        // --
                        // Implement: skip to padding section.
                        // For clarity: set nread = 0 handled specially.
                        // --
                        // do it:
                        self.handle_sync_noerror_zero(partread);
                        continue;
                    } else {
                        continue;
                    }
                } else {
                    exit_status = 1;
                    break;
                }
            }

            let mut n_bytes_read = nread as usize;

            if n_bytes_read < self.input_blocksize {
                self.r_partial += 1;
                partread = n_bytes_read;
                if self.conversions_mask & conv::SYNC != 0 {
                    if self.conversions_mask & conv::NOERROR == 0 {
                        let fill = if self.conversions_mask & (conv::BLOCK | conv::UNBLOCK) != 0 {
                            b' '
                        } else {
                            0
                        };
                        for b in self.ibuf[n_bytes_read..self.input_blocksize].iter_mut() {
                            *b = fill;
                        }
                    }
                    n_bytes_read = self.input_blocksize;
                }
            } else {
                self.r_full += 1;
                partread = 0;
            }

            if self.obuf_onebuf {
                // ibuf == obuf: write directly.
                let nwritten = self.iwrite(0, n_bytes_read);
                self.w_bytes += nwritten as i64;
                if nwritten != n_bytes_read {
                    let e = errno();
                    prog_diag(&self.prog, b"error writing", &quoteaf(&self.output_file), e);
                    return 1;
                } else if n_bytes_read == self.input_blocksize {
                    self.w_full += 1;
                } else {
                    self.w_partial += 1;
                }
                continue;
            }

            if self.translation_needed {
                self.translate_ibuf(n_bytes_read);
            }

            let (bufstart, nb) = if self.conversions_mask & conv::SWAB != 0 {
                self.swab_buffer(n_bytes_read)
            } else {
                (0usize, n_bytes_read)
            };

            if self.conversions_mask & conv::BLOCK != 0 {
                self.copy_with_block(bufstart, nb);
            } else if self.conversions_mask & conv::UNBLOCK != 0 {
                self.copy_with_unblock(bufstart, nb);
            } else {
                self.copy_simple(bufstart, nb);
            }
        }

        // Flush saved swab byte.
        if self.saved_byte >= 0 {
            let c = self.saved_byte as u8;
            if self.conversions_mask & conv::BLOCK != 0 {
                self.ibuf[0] = c;
                self.copy_with_block(0, 1);
            } else if self.conversions_mask & conv::UNBLOCK != 0 {
                self.ibuf[0] = c;
                self.copy_with_unblock(0, 1);
            } else {
                self.output_char(c);
            }
        }

        // conv=block trailing pad.
        if self.conversions_mask & conv::BLOCK != 0 && self.col > 0 {
            for _ in self.col..self.conversion_blocksize {
                self.output_char(self.space_character);
            }
        }
        // conv=unblock trailing newline.
        if self.col != 0 && self.conversions_mask & conv::UNBLOCK != 0 {
            self.output_char(self.newline_character);
        }

        // Write last partial output block.
        if self.oc != 0 {
            let nwritten = self.iwrite(0, self.oc);
            self.w_bytes += nwritten as i64;
            if nwritten != 0 {
                self.w_partial += 1;
            }
            if nwritten != self.oc {
                let e = errno();
                prog_diag(&self.prog, b"error writing", &quoteaf(&self.output_file), e);
                return 1;
            }
        }

        // ftruncate after sparse seek on regular file.
        if self.final_op_was_seek {
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: fstat.
            if unsafe { libc::fstat(self.out_fd, &mut st) } != 0 {
                let e = errno();
                prog_diag(&self.prog, b"cannot fstat", &quoteaf(&self.output_file), e);
                return 1;
            }
            if (st.st_mode & libc::S_IFMT) == libc::S_IFREG {
                // SAFETY: lseek.
                let output_offset = unsafe { libc::lseek(self.out_fd, 0, libc::SEEK_CUR) };
                if output_offset >= 0 && st.st_size < output_offset {
                    // SAFETY: ftruncate.
                    if unsafe { libc::ftruncate(self.out_fd, output_offset) } != 0 {
                        let e = errno();
                        let mut m = self.prog.clone();
                        m.extend_from_slice(b": failed to truncate to ");
                        m.extend_from_slice(output_offset.to_string().as_bytes());
                        m.extend_from_slice(b" bytes in output file ");
                        m.extend_from_slice(&quoteaf(&self.output_file));
                        m.extend_from_slice(b": ");
                        m.extend_from_slice(&errno_str(e));
                        m.push(b'\n');
                        stderr_write(&m);
                        return 1;
                    }
                }
            }
        }

        if self.conversions_mask & (conv::FDATASYNC | conv::FSYNC) != 0
            && self.status_level == StatusLevel::Progress
            && 0 <= self.reported_w_bytes
            && self.reported_w_bytes < self.w_bytes
        {
            self.print_xfer_stats(true);
        }

        exit_status
    }

    /// conv=sync+noerror with nread=0: pad whole block with NUL/space
    /// and proceed as a full read (GNU sets nread=0 then the partial
    /// path pads and counts). Emulate by padding + counting a partial.
    fn handle_sync_noerror_zero(&mut self, partread: usize) {
        let _ = partread;
        // GNU: nread=0 → falls into "n_bytes_read < input_blocksize"
        // path → r_partial++, pad with sync fill, n_bytes_read=ibs.
        // But partread was 0 → bad_portion=ibs already consumed.
        self.r_partial += 1;
        let fill = if self.conversions_mask & (conv::BLOCK | conv::UNBLOCK) != 0 {
            b' '
        } else {
            0
        };
        for b in self.ibuf.iter_mut().take(self.input_blocksize) {
            *b = fill;
        }
        // Process as a full input block through the copy pipeline.
        let n_bytes_read = self.input_blocksize;
        if self.obuf_onebuf {
            let nwritten = self.iwrite(0, n_bytes_read);
            self.w_bytes += nwritten as i64;
            if nwritten != n_bytes_read {
                let e = errno();
                prog_diag(&self.prog, b"error writing", &quoteaf(&self.output_file), e);
                self.quit(1);
            } else {
                self.w_full += 1;
            }
            return;
        }
        if self.translation_needed {
            self.translate_ibuf(n_bytes_read);
        }
        let (bufstart, nb) = if self.conversions_mask & conv::SWAB != 0 {
            self.swab_buffer(n_bytes_read)
        } else {
            (0usize, n_bytes_read)
        };
        if self.conversions_mask & conv::BLOCK != 0 {
            self.copy_with_block(bufstart, nb);
        } else if self.conversions_mask & conv::UNBLOCK != 0 {
            self.copy_with_unblock(bufstart, nb);
        } else {
            self.copy_simple(bufstart, nb);
        }
    }

    /// iwrite from an arbitrary buffer (seek-zero-fill path).
    fn iwrite_buf(&mut self, buf: &[u8]) -> usize {
        // Write buf directly, honoring sparse conversion on NUL runs.
        let mut total = 0usize;
        while total < buf.len() {
            if let Some(sig) = self.process_signals() {
                self.finish_up_interrupt(sig);
            }
            self.final_op_was_seek = false;
            let mut nwritten: isize = 0;
            if self.conversions_mask & conv::SPARSE != 0 && buf[total..].iter().all(|&b| b == 0) {
                // SAFETY: lseek.
                let r =
                    unsafe { libc::lseek(self.out_fd, (buf.len() - total) as i64, libc::SEEK_CUR) };
                if r < 0 {
                    self.conversions_mask &= !conv::SPARSE;
                } else {
                    self.final_op_was_seek = true;
                    nwritten = (buf.len() - total) as isize;
                }
            }
            if nwritten == 0 {
                // SAFETY: write.
                nwritten = unsafe {
                    libc::write(
                        self.out_fd,
                        buf[total..].as_ptr() as *const _,
                        buf.len() - total,
                    ) as isize
                };
            }
            if nwritten < 0 {
                if errno() != libc::EINTR {
                    break;
                }
            } else if nwritten == 0 {
                errno_set(libc::ENOSPC);
                break;
            } else {
                total += nwritten as usize;
            }
        }
        total
    }

    /// iread_fnc into max_bytes (partial final block).
    fn iread_fnc_into(&mut self, size: usize) -> isize {
        if self.fullblock {
            self.iread_fullblock(size)
        } else {
            self.iread(size)
        }
    }
}

// ==================================================================
// dd.c — fd setup + main flow
// ==================================================================

/// ifd_reopen(): open FILE with flags/mode and dup2 onto desired_fd,
/// retrying on EINTR.
fn ifd_reopen(desired_fd: i32, file: &[u8], flags: i32, mode: libc::mode_t) -> Result<(), i32> {
    let c = match std::ffi::CString::new(file) {
        Ok(c) => c,
        Err(_) => return Err(libc::EINVAL),
    };
    loop {
        // SAFETY: open/dup2/close.
        let fd = unsafe { libc::open(c.as_ptr(), flags, mode) };
        if fd < 0 {
            let e = errno();
            if e == libc::EINTR {
                continue;
            }
            return Err(e);
        }
        if fd != desired_fd {
            // SAFETY: dup2.
            if unsafe { libc::dup2(fd, desired_fd) } < 0 {
                let e = errno();
                // SAFETY: close.
                unsafe { libc::close(fd) };
                return Err(e);
            }
            // SAFETY: close.
            unsafe { libc::close(fd) };
        }
        return Ok(());
    }
}

/// install_signal_handlers(): SIGINT → interrupt, SIGUSR1 (SIGINFO on
/// Linux) → stats, unless POSIXLY_CORRECT for the info signal.
fn install_signal_handlers() {
    // POSIXLY_CORRECT suppresses SIGUSR1-as-SIGINFO.
    let posix = std::env::var_os("POSIXLY_CORRECT").is_some();
    let catch_info = !posix; // SIGINFO == SIGUSR1 on Linux

    unsafe {
        // SIGINT: SA_NODEFER|SA_RESETHAND, ignored-handler check.
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = interrupt_handler as *const () as usize;
        sa.sa_flags = libc::SA_NODEFER | libc::SA_RESETHAND;
        libc::sigemptyset(&mut sa.sa_mask);
        // Only install if current handler isn't SIG_IGN.
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGINT, std::ptr::null(), &mut old);
        if old.sa_sigaction != libc::SIG_IGN {
            libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        }
        if catch_info {
            let mut sa2: libc::sigaction = std::mem::zeroed();
            sa2.sa_sigaction = siginfo_handler as *const () as usize;
            sa2.sa_flags = 0;
            libc::sigemptyset(&mut sa2.sa_mask);
            libc::sigaction(libc::SIGUSR1, &sa2, std::ptr::null_mut());
        }
    }
}

/// Options handed to run() by main.rs (argv already option-parsed).
pub struct DdOpts {
    /// argv[0] verbatim (diagnostic prefix).
    pub prog: Vec<u8>,
    /// Remaining operands (OPERAND=VALUE strings, order preserved).
    pub operands: Vec<Vec<u8>>,
}

/// dd_run(): the whole main() flow. Returns process exit status.
pub fn run(opts: &DdOpts) -> i32 {
    let prog = opts.prog.clone();
    install_signal_handlers();

    let mut dd = Dd::new(prog.clone());

    // Decode arguments.
    if scanargs(&prog, &mut dd, &opts.operands).is_err() {
        return 1;
    }
    dd.apply_translations();

    // Input.
    if !dd.input_file_set {
        dd.input_file = b"standard input".to_vec();
        if let Err(e) = dd.set_fd_flags(libc::STDIN_FILENO, dd.input_flags, &dd.input_file) {
            prog_diag(&prog, b"setting flags for", &quoteaf(&dd.input_file), e);
            return 1;
        }
    } else {
        match ifd_reopen(
            libc::STDIN_FILENO,
            &dd.input_file,
            libc::O_RDONLY | dd.input_flags,
            0,
        ) {
            Ok(()) => {}
            Err(e) => {
                prog_diag(&prog, b"failed to open", &quoteaf(&dd.input_file), e);
                return 1;
            }
        }
    }
    dd.in_fd = libc::STDIN_FILENO;

    // Input seekability.
    errno_set(0);
    // SAFETY: lseek.
    let off = unsafe { libc::lseek(dd.in_fd, 0, libc::SEEK_CUR) };
    dd.input_seekable = off >= 0;
    dd.input_offset = off.max(0);
    dd.input_seek_errno = errno();

    // Output.
    if !dd.output_file_set {
        dd.output_file = b"standard output".to_vec();
        if let Err(e) = dd.set_fd_flags(libc::STDOUT_FILENO, dd.output_flags, &dd.output_file) {
            prog_diag(&prog, b"setting flags for", &quoteaf(&dd.output_file), e);
            return 1;
        }
    } else {
        let perms: libc::mode_t = 0o666; // MODE_RW_UGO
        let mut oflags = dd.output_flags;
        if dd.conversions_mask & conv::NOCREAT == 0 {
            oflags |= libc::O_CREAT;
        }
        if dd.conversions_mask & conv::EXCL != 0 {
            oflags |= libc::O_EXCL;
        }
        if dd.seek_records == 0 && dd.conversions_mask & conv::NOTRUNC == 0 {
            oflags |= libc::O_TRUNC;
        }
        // size = seek_records*obs + seek_bytes (checked)
        let size: Option<i64> = (dd.seek_records as i128)
            .checked_mul(dd.output_blocksize as i128)
            .and_then(|v| v.checked_add(dd.seek_bytes as i128))
            .and_then(|v| i64::try_from(v).ok());
        if size.is_none() && dd.conversions_mask & conv::NOTRUNC == 0 {
            let mut m = prog.clone();
            m.extend_from_slice(b": offset too large: cannot truncate to a length of seek=");
            m.extend_from_slice(dd.seek_records.to_string().as_bytes());
            m.extend_from_slice(b" (");
            m.extend_from_slice(dd.output_blocksize.to_string().as_bytes());
            m.extend_from_slice(b"-byte) blocks\n");
            stderr_write(&m);
            return 1;
        }

        // Try O_RDWR first when seeking (need read for ftruncate path).
        let mut opened = false;
        if dd.seek_records != 0
            && ifd_reopen(
                libc::STDOUT_FILENO,
                &dd.output_file,
                libc::O_RDWR | oflags,
                perms,
            )
            .is_ok()
        {
            opened = true;
        }
        if !opened {
            match ifd_reopen(
                libc::STDOUT_FILENO,
                &dd.output_file,
                libc::O_WRONLY | oflags,
                perms,
            ) {
                Ok(()) => {}
                Err(e) => {
                    prog_diag(&prog, b"failed to open", &quoteaf(&dd.output_file), e);
                    return 1;
                }
            }
        }
        dd.out_fd = libc::STDOUT_FILENO;

        // ftruncate for seek without notrunc.
        if dd.seek_records != 0 && dd.conversions_mask & conv::NOTRUNC == 0 {
            if let Some(sz) = size {
                // SAFETY: ftruncate.
                if unsafe { libc::ftruncate(dd.out_fd, sz) } != 0 {
                    let ferr = errno();
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    // SAFETY: fstat.
                    let stat_ok = unsafe { libc::fstat(dd.out_fd, &mut st) } == 0;
                    let is_reg = stat_ok && (st.st_mode & libc::S_IFMT) == libc::S_IFREG;
                    let is_dir = stat_ok && (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
                    // S_TYPEISSHM: SysV shm appears as regular on Linux.
                    if is_reg || is_dir {
                        let mut m = prog.clone();
                        m.extend_from_slice(b": failed to truncate to ");
                        m.extend_from_slice(sz.to_string().as_bytes());
                        m.extend_from_slice(b" bytes in output file ");
                        m.extend_from_slice(&quoteaf(&dd.output_file));
                        m.extend_from_slice(b": ");
                        m.extend_from_slice(&errno_str(ferr));
                        m.push(b'\n');
                        stderr_write(&m);
                        dd.exit_status_hint = 1;
                    }
                }
            }
        }
    }

    dd.start_time = hrxtime();
    dd.next_time = dd.start_time + 1_000_000_000;

    let mut exit_status = dd.dd_copy();
    if dd.exit_status_hint != 0 {
        exit_status = dd.exit_status_hint;
    }

    let sync_status = dd.synchronize_output();
    if sync_status != 0 {
        exit_status = sync_status;
    }

    // nocache invalidation to EOF.
    if dd.max_records == 0 && dd.max_bytes == 0 {
        if dd.i_nocache {
            // best-effort; GNU reports fadvise errors — rare, skip diag
            dd.invalidate_cache(dd.in_fd, true, 0);
        }
        if dd.o_nocache {
            dd.invalidate_cache(dd.out_fd, false, 0);
        }
    } else {
        if dd.i_nocache || dd.i_nocache_eof {
            dd.invalidate_cache(dd.in_fd, true, 0);
        }
        if dd.o_nocache || dd.o_nocache_eof {
            dd.invalidate_cache(dd.out_fd, false, 0);
        }
    }

    // finish_up(): process signals, cleanup, stats.
    if let Some(sig) = dd.process_signals() {
        dd.cleanup_no_stats();
        dd.print_stats(false);
        // SAFETY: re-raise.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
        return 128 + sig;
    }
    dd.cleanup_no_stats();
    dd.print_stats(false);
    stdout_flush_all();
    exit_status
}
