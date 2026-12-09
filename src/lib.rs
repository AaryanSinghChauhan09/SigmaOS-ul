// SPDX-License-Identifier: GPL-3.0-or-later
//! ul — underline filter for nroff-style overstrike output.
//!
//! Reads files (or stdin) containing backspace/escape overstrike sequences
//! and re-emits them using the terminal's own underline/bold/reverse
//! capabilities.  Faithful port of util-linux `ul(1)` semantics, including
//! the half-line (`ESC 8/9`) model, `-i` indicated mode and the
//! overstrike/`uc` fallbacks for terminals without underline support.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod terminfo;

use std::io::{self, Write};
use terminfo::{cap_index, flag_index, TermInfo};
use unicode_width::UnicodeWidthChar;

const ESC: u32 = 0x1b;
const SO: u32 = 0x0e;
const SI: u32 = 0x0f;
const HFWD: u32 = b'9' as u32;
const HREV: u32 = b'8' as u32;
const FREV: u32 = b'7' as u32;

const NORMAL_CHARSET: u8 = 0;
const ALTERNATIVE_CHARSET: u8 = 1;
const SUPERSCRIPT: u8 = 2;
const SUBSCRIPT: u8 = 4;
const UNDERLINE: u8 = 8;
const BOLD: u8 = 16;

/// One screen cell: the wide char, its display width and attribute mode.
#[derive(Clone, Copy, Default)]
struct UlChar {
    c_char: u32,
    c_width: i32,
    c_mode: u8,
}

/// Resolved terminfo capabilities (post-fallback).
struct TermCaps {
    curs_up: Option<Vec<u8>>,
    curs_right: Option<Vec<u8>>,
    curs_left: Option<Vec<u8>>,
    enter_standout: Option<Vec<u8>>,
    exit_standout: Option<Vec<u8>>,
    enter_underline: Option<Vec<u8>>,
    exit_underline: Option<Vec<u8>>,
    enter_dim: Option<Vec<u8>>,
    enter_bold: Option<Vec<u8>>,
    enter_reverse: Option<Vec<u8>>,
    under_char: Option<Vec<u8>>,
    exit_attributes: Option<Vec<u8>>,
}

impl TermCaps {
    fn from_term(ti: Option<&TermInfo>) -> Self {
        let get = |name: &str| -> Option<Vec<u8>> {
            let idx = cap_index(name)?;
            ti.and_then(|t| t.str_at(idx)).map(<[u8]>::to_vec)
        };
        let mut tcs = TermCaps {
            curs_up: get("cuu1"),
            curs_right: get("cuf1"),
            curs_left: get("cub1"),
            enter_standout: get("smso"),
            exit_standout: get("rmso"),
            enter_underline: get("smul"),
            exit_underline: get("rmul"),
            enter_dim: get("dim"),
            enter_bold: get("bold"),
            enter_reverse: get("rev"),
            under_char: get("uc"),
            exit_attributes: get("sgr0"),
        };
        if tcs.curs_left.is_none() {
            tcs.curs_left = Some(b"\x08".to_vec());
        }
        if tcs.enter_bold.is_none() && tcs.enter_reverse.is_some() {
            tcs.enter_bold = tcs.enter_reverse.clone();
        }
        if tcs.enter_bold.is_none() && tcs.enter_standout.is_some() {
            tcs.enter_bold = tcs.enter_standout.clone();
        }
        if tcs.enter_underline.is_none() && tcs.enter_standout.is_some() {
            tcs.enter_underline = tcs.enter_standout.clone();
            tcs.exit_underline = tcs.exit_standout.clone();
        }
        if tcs.enter_dim.is_none() && tcs.enter_standout.is_some() {
            tcs.enter_dim = tcs.enter_standout.clone();
        }
        if tcs.enter_reverse.is_none() && tcs.enter_standout.is_some() {
            tcs.enter_reverse = tcs.enter_standout.clone();
        }
        if tcs.exit_attributes.is_none() && tcs.exit_standout.is_some() {
            tcs.exit_attributes = tcs.exit_standout.clone();
        }
        tcs
    }
}

/// Streaming state for the ul filter.
pub struct Ul {
    caps: TermCaps,
    column: usize,
    max_column: usize,
    half_position: i32,
    up_line: usize,
    mode: u8,
    current_mode: u8,
    buf: Vec<UlChar>,
    buflen: usize,
    indicated: bool,
    must_use_uc: bool,
    must_overstrike: bool,
    out: Vec<u8>,
    escape_error: Option<(u32, i64)>,
    utf8: bool,
}

impl Ul {
    /// Create a filter bound to `ti` (the resolved terminfo entry, or `None`
    /// for a terminal with no capabilities).  `indicated` selects `-i`;
    /// `utf8` selects multibyte output encoding (vs raw single-byte).
    pub fn new(ti: Option<&TermInfo>, indicated: bool, utf8: bool) -> Self {
        let flag = |name: &str| -> bool {
            flag_index(name)
                .and_then(|i| ti.and_then(|t| t.flag_at(i)))
                .unwrap_or(false)
        };
        let caps = TermCaps::from_term(ti);
        let must_use_uc = caps.under_char.is_some() && caps.enter_underline.is_none();
        let must_overstrike = (flag("os") && caps.enter_bold.is_none())
            || (flag("ul") && caps.enter_underline.is_none() && caps.under_char.is_none());
        Self {
            caps,
            column: 0,
            max_column: 0,
            half_position: 0,
            up_line: 0,
            mode: NORMAL_CHARSET,
            current_mode: NORMAL_CHARSET,
            buf: vec![UlChar::default(); 8192],
            buflen: 8192,
            indicated,
            must_use_uc,
            must_overstrike,
            out: Vec::new(),
            escape_error: None,
            utf8,
        }
    }

    /// Feed raw input bytes (UTF-8 or single-byte locale stream) through the
    /// filter.  Invalid multibyte sequences terminate processing, matching
    /// `getwc` returning `WEOF`.
    pub fn filter_bytes(&mut self, data: &[u8], utf8: bool) {
        let chars = decode(data, utf8);
        self.filter_chars(&chars);
    }

    /// Feed decoded wide characters through the filter.
    pub fn filter_chars(&mut self, chars: &[u32]) {
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            match c {
                0x08 => {
                    // '\b'
                    self.set_column(self.column.saturating_sub(1));
                }
                0x09 => {
                    // '\t'
                    self.set_column((self.column + 8) & !7);
                }
                0x0d => {
                    // '\r'
                    self.set_column(0);
                }
                c if c == SO => {
                    self.mode |= ALTERNATIVE_CHARSET;
                }
                c if c == SI => {
                    self.mode &= !ALTERNATIVE_CHARSET;
                }
                c if c == ESC => match self.handle_escape(chars, &mut i) {
                    Ok(()) => {}
                    Err(e) => {
                        self.escape_error = Some(e);
                        return;
                    }
                },
                c if c == b'_' as u32 => {
                    if self.cell_char(self.column) != 0 || self.cell_width(self.column) < 0 {
                        while self.cell_width(self.column) < 0 && self.column > 0 {
                            self.column -= 1;
                        }
                        let width = self.cell_width(self.column);
                        for _ in 0..width.max(0) {
                            self.cell_mode_or(self.column, UNDERLINE | self.mode);
                            self.column += 1;
                        }
                        self.set_column(self.column);
                    } else {
                        self.put_char_raw(self.column, b'_' as u32, 1);
                        self.cell_width_set(self.column, 1);
                        self.set_column(self.column + 1);
                    }
                }
                c if c == b' ' as u32 => {
                    self.set_column(self.column + 1);
                }
                0x0a => {
                    // '\n'
                    self.flush_line();
                }
                0x0c => {
                    // '\f'
                    self.flush_line();
                    self.out.push(0x0c);
                }
                _ => {
                    if !self.is_wprint(c) {
                        continue;
                    }
                    let mut width = self.wcwidth(c);
                    self.need_column(self.column + width.max(0) as usize);
                    if self.cell_char(self.column) == 0 {
                        self.put_char_raw(self.column, c, width);
                        for k in 0..width.max(0) {
                            self.cell_mode_set(self.column + k as usize, self.mode);
                        }
                        self.cell_width_set(self.column, width);
                        for k in 1..width.max(0) {
                            self.cell_width_set(self.column + k as usize, -1);
                        }
                    } else if self.cell_char(self.column) == b'_' as u32 {
                        self.put_char_raw(self.column, c, width);
                        for k in 0..width.max(0) {
                            self.cell_mode_or(self.column + k as usize, UNDERLINE | self.mode);
                        }
                        self.cell_width_set(self.column, width);
                        for k in 1..width.max(0) {
                            self.cell_width_set(self.column + k as usize, -1);
                        }
                    } else if self.cell_char(self.column) == c {
                        for k in 0..width.max(0) {
                            self.cell_mode_or(self.column + k as usize, BOLD | self.mode);
                        }
                    } else {
                        width = self.cell_width(self.column);
                        for k in 0..width.max(0) {
                            self.cell_mode_set(self.column + k as usize, self.mode);
                        }
                    }
                    self.set_column(self.column + width.max(0) as usize);
                }
            }
        }
        if self.max_column > 0 {
            self.flush_line();
        }
    }
}

impl Ul {
    // -- buffer primitives -------------------------------------------------

    fn need_column(&mut self, new_max: usize) {
        self.max_column = new_max;
        while new_max >= self.buflen {
            self.buflen *= 2;
            self.buf.resize(self.buflen, UlChar::default());
        }
    }

    fn set_column(&mut self, column: usize) {
        self.column = column;
        if self.max_column < self.column {
            self.need_column(self.column);
        }
    }

    fn init_buffer(&mut self) {
        for c in self.buf.iter_mut().take(self.max_column) {
            *c = UlChar::default();
        }
        self.set_column(0);
        self.max_column = 0;
        self.mode &= ALTERNATIVE_CHARSET;
    }

    fn cell(&self, col: usize) -> UlChar {
        self.buf.get(col).copied().unwrap_or_default()
    }

    fn cell_char(&self, col: usize) -> u32 {
        self.cell(col).c_char
    }

    fn cell_width(&self, col: usize) -> i32 {
        self.cell(col).c_width
    }

    fn cell_width_set(&mut self, col: usize, w: i32) {
        if let Some(c) = self.buf.get_mut(col) {
            c.c_width = w;
        }
    }

    fn cell_mode_or(&mut self, col: usize, m: u8) {
        if let Some(c) = self.buf.get_mut(col) {
            c.c_mode |= m;
        }
    }

    fn cell_mode_set(&mut self, col: usize, m: u8) {
        if let Some(c) = self.buf.get_mut(col) {
            c.c_mode = m;
        }
    }

    fn put_char_raw(&mut self, col: usize, ch: u32, _width: i32) {
        if let Some(c) = self.buf.get_mut(col) {
            c.c_char = ch;
        }
    }

    // -- output primitives -------------------------------------------------

    /// `tputs` emulation: terminfo padding directives `$<...>` are consumed
    /// (padding is only emitted for real baud delays, which never applies
    /// to captured output).
    fn print_line(&mut self, cap: &Option<Vec<u8>>) {
        if let Some(s) = cap {
            let mut i = 0;
            while i < s.len() {
                if s[i] == b'$' && i + 1 < s.len() && s[i + 1] == b'<' {
                    if let Some(end) = s[i + 2..].iter().position(|&b| b == b'>') {
                        i += 2 + end + 1;
                        continue;
                    }
                }
                self.out.push(s[i]);
                i += 1;
            }
        }
    }

    fn put_char(&mut self, c: u32) {
        // In a single-byte locale `putwchar` emits the raw byte value.
        if !self.utf8 && c <= 0xff {
            self.out.push(c as u8);
            return;
        }
        if let Some(ch) = char::from_u32(c) {
            let mut buf = [0u8; 4];
            self.out
                .extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        }
    }

    fn put_wcs(&mut self, chars: &[u32]) {
        for &c in chars {
            self.put_char(c);
        }
    }

    // -- mode handling -----------------------------------------------------

    fn set_mode(&mut self, new_mode: u8) {
        if !self.indicated {
            if self.current_mode != NORMAL_CHARSET && new_mode != NORMAL_CHARSET {
                self.set_mode(NORMAL_CHARSET);
            }
            match new_mode {
                NORMAL_CHARSET => match self.current_mode {
                    NORMAL_CHARSET => {}
                    UNDERLINE => {
                        let cap = self.caps.exit_underline.clone();
                        self.print_line(&cap);
                    }
                    _ => {
                        let cap = self.caps.exit_attributes.clone();
                        self.print_line(&cap);
                    }
                },
                ALTERNATIVE_CHARSET => {
                    let cap = self.caps.enter_reverse.clone();
                    self.print_line(&cap);
                }
                SUPERSCRIPT => {
                    let a = self.caps.enter_underline.clone();
                    self.print_line(&a);
                    let b = self.caps.enter_dim.clone();
                    self.print_line(&b);
                }
                SUBSCRIPT => {
                    let cap = self.caps.enter_dim.clone();
                    self.print_line(&cap);
                }
                UNDERLINE => {
                    let cap = self.caps.enter_underline.clone();
                    self.print_line(&cap);
                }
                BOLD => {
                    let cap = self.caps.enter_bold.clone();
                    self.print_line(&cap);
                }
                _ => {
                    let cap = self.caps.enter_standout.clone();
                    self.print_line(&cap);
                }
            }
        }
        self.current_mode = new_mode;
    }

    fn indicate_attribute(&mut self) {
        let mut chars: Vec<u32> = Vec::with_capacity(self.max_column + 1);
        for i in 0..self.max_column {
            let m = self.cell(i).c_mode;
            chars.push(match m {
                NORMAL_CHARSET => b' ' as u32,
                ALTERNATIVE_CHARSET => b'g' as u32,
                SUPERSCRIPT => b'^' as u32,
                SUBSCRIPT => b'v' as u32,
                UNDERLINE => b'_' as u32,
                BOLD => b'!' as u32,
                _ => b'X' as u32,
            });
        }
        while chars.last() == Some(&(b' ' as u32)) {
            chars.pop();
        }
        self.put_wcs(&chars);
        self.out.push(b'\n');
    }

    fn output_char(&mut self, c: u32, width: i32) {
        self.put_char(c);
        if self.must_use_uc && (self.current_mode & UNDERLINE) != 0 {
            for _ in 0..width.max(0) {
                let cap = self.caps.curs_left.clone();
                self.print_line(&cap);
            }
            for _ in 0..width.max(0) {
                let cap = self.caps.under_char.clone();
                self.print_line(&cap);
            }
        }
    }

    fn overstrike(&mut self) {
        let mut chars: Vec<u32> = Vec::with_capacity(self.max_column + 1);
        let mut had_bold = false;
        let mut i = 0usize;
        while i < self.max_column {
            let cell = self.cell(i);
            match cell.c_mode {
                NORMAL_CHARSET => chars.push(b' ' as u32),
                UNDERLINE => chars.push(b'_' as u32),
                BOLD => {
                    chars.push(cell.c_char);
                    if cell.c_width > 1 {
                        i += (cell.c_width - 1) as usize;
                    }
                    had_bold = true;
                }
                _ => chars.push(b' ' as u32),
            }
            i += 1;
        }
        self.out.push(b'\r');
        while chars.last() == Some(&(b' ' as u32)) {
            chars.pop();
        }
        self.put_wcs(&chars);
        if had_bold {
            self.out.push(b'\r');
            let mapped: Vec<u32> = chars
                .iter()
                .map(|&c| if c == b'_' as u32 { b' ' as u32 } else { c })
                .collect();
            self.put_wcs(&mapped);
            self.out.push(b'\r');
            self.put_wcs(&mapped);
        }
    }

    fn flush_line(&mut self) {
        let mut last_mode = NORMAL_CHARSET;
        let mut had_mode = false;
        let mut i = 0usize;
        while i < self.max_column {
            let cell = self.cell(i);
            if cell.c_mode != last_mode {
                had_mode = true;
                self.set_mode(cell.c_mode);
                last_mode = cell.c_mode;
            }
            if cell.c_char == 0 {
                if self.up_line > 0 {
                    let cap = self.caps.curs_right.clone();
                    self.print_line(&cap);
                } else {
                    self.output_char(b' ' as u32, 1);
                }
            } else {
                self.output_char(cell.c_char, cell.c_width);
            }
            if cell.c_width > 1 {
                i += (cell.c_width - 1) as usize;
            }
            i += 1;
        }
        if last_mode != NORMAL_CHARSET {
            self.set_mode(NORMAL_CHARSET);
        }
        if self.must_overstrike && had_mode {
            self.overstrike();
        }
        self.out.push(b'\n');
        if self.indicated && had_mode {
            self.indicate_attribute();
        }
        if self.up_line > 0 {
            self.up_line -= 1;
        }
        self.init_buffer();
    }

    fn forward(&mut self) {
        let old_column = self.column;
        let old_maximum = self.max_column;
        self.flush_line();
        self.set_column(old_column);
        self.max_column = old_maximum;
    }

    fn reverse(&mut self) {
        self.up_line += 1;
        self.forward();
        let cap = self.caps.curs_up.clone();
        self.print_line(&cap);
        let cap = self.caps.curs_up.clone();
        self.print_line(&cap);
        self.up_line += 1;
    }

    /// Handle `ESC` + following char.  Returns Err((ESC, ch)) on unknown.
    fn handle_escape(&mut self, chars: &[u32], i: &mut usize) -> Result<(), (u32, i64)> {
        if *i >= chars.len() {
            return Err((ESC, -1));
        }
        let c = chars[*i];
        *i += 1;
        match c {
            HREV => {
                if self.half_position > 0 {
                    self.mode &= !SUBSCRIPT;
                    self.half_position -= 1;
                } else if self.half_position == 0 {
                    self.mode |= SUPERSCRIPT;
                    self.half_position -= 1;
                } else {
                    self.half_position = 0;
                    self.reverse();
                }
            }
            HFWD => {
                if self.half_position < 0 {
                    self.mode &= !SUPERSCRIPT;
                    self.half_position += 1;
                } else if self.half_position == 0 {
                    self.mode |= SUBSCRIPT;
                    self.half_position += 1;
                } else {
                    self.half_position = 0;
                    self.forward();
                }
            }
            FREV => self.reverse(),
            _ => return Err((ESC, c as i64)),
        }
        Ok(())
    }

    /// Take the accumulated output.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    /// Whether an unknown-escape error occurred; returns (ESC, char).
    pub fn escape_error(&self) -> Option<(u32, i64)> {
        self.escape_error
    }
}

/// Decode input bytes to wide chars.  In UTF-8 mode an invalid sequence
/// truncates the stream (as `getwc` hitting `WEOF` would); in single-byte
/// mode each byte maps to its value.
fn decode(data: &[u8], utf8: bool) -> Vec<u32> {
    if !utf8 {
        // Single-byte (ASCII) locale: bytes >= 0x80 are invalid and make
        // `getwc` return WEOF, terminating the stream.
        return data
            .iter()
            .take_while(|&&b| b < 0x80)
            .map(|&b| b as u32)
            .collect();
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b < 0x80 {
            out.push(b as u32);
            i += 1;
            continue;
        }
        let (len, mut cp) = if b >= 0xf0 {
            (4usize, (b & 0x07) as u32)
        } else if b >= 0xe0 {
            (3, (b & 0x0f) as u32)
        } else if b >= 0xc0 {
            (2, (b & 0x1f) as u32)
        } else {
            break; // stray continuation byte -> WEOF
        };
        if i + len > data.len() {
            break;
        }
        let mut ok = true;
        for k in 1..len {
            let cb = data[i + k];
            if cb & 0xc0 != 0x80 {
                ok = false;
                break;
            }
            cp = (cp << 6) | (cb & 0x3f) as u32;
        }
        if !ok || cp > 0x10ffff || (0xd800..0xe000).contains(&cp) {
            break;
        }
        out.push(cp);
        i += len;
    }
    out
}

impl Ul {
    /// `iswprint` for the active locale: ASCII printable in single-byte
    /// locales, Unicode width-bearing chars under UTF-8.
    fn is_wprint(&self, c: u32) -> bool {
        if !self.utf8 {
            return (0x20..0x7f).contains(&c);
        }
        let Some(ch) = char::from_u32(c) else {
            return false;
        };
        !ch.is_control() && UnicodeWidthChar::width(ch).is_some()
    }

    /// `wcwidth` for the active locale.
    fn wcwidth(&self, c: u32) -> i32 {
        if !self.is_wprint(c) {
            return -1;
        }
        if !self.utf8 {
            return 1;
        }
        char::from_u32(c)
            .and_then(UnicodeWidthChar::width)
            .map(|w| w as i32)
            .unwrap_or(-1)
    }
}

/// Run the filter over `data`, returning the emitted bytes.
/// `utf8` selects multibyte decoding; `indicated` selects `-i` mode.
pub fn run(data: &[u8], ti: Option<&TermInfo>, indicated: bool, utf8: bool) -> Vec<u8> {
    let mut ul = Ul::new(ti, indicated, utf8);
    ul.filter_bytes(data, utf8);
    ul.take_output()
}

/// Write `data` through the filter to `w`.
pub fn run_to_writer(
    data: &[u8],
    ti: Option<&TermInfo>,
    indicated: bool,
    utf8: bool,
    w: &mut dyn Write,
) -> io::Result<()> {
    let out = run(data, ti, indicated, utf8);
    w.write_all(&out)
}
