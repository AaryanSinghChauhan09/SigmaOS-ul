// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal compiled-terminfo reader.
//!
//! Parses the binary terminfo format written by `tic` (ncurses): a six-short
//! header, the terminal-name list, the boolean bytes, the numeric shorts,
//! the string-offset table and the string table.  Layout follows ncurses'
//! `read_entry.c`: every field is little-endian, and a pad byte is inserted
//! after the boolean section when `name_size + bool_count` is odd.

use std::fs;
use std::path::{Path, PathBuf};

const MAGIC_16: u16 = 0x011a;
const MAGIC_32: u16 = 0x021e;

/// String-capability indices in the compiled table (order fixed by the
/// terminfo capability list; only the capabilities `ul` consumes are named).
mod cap {
    pub const CUB1: usize = 14;
    pub const CUD1: usize = 11;
    pub const CUF1: usize = 17;
    pub const CUU1: usize = 19;
    pub const HOME: usize = 12;
    pub const CR: usize = 2;
    pub const SMACS: usize = 25;
    pub const RMACS: usize = 38;
    pub const SMCUP: usize = 28;
    pub const RMCUP: usize = 40;
    pub const SMXX: usize = 89; // smkx
    pub const RMXX: usize = 88; // rmkx
    pub const BLINK: usize = 26;
    pub const BOLD: usize = 27;
    pub const DIM: usize = 30;
    pub const INVIS: usize = 32;
    pub const PROT: usize = 33;
    pub const REV: usize = 34;
    pub const SMSO: usize = 35;
    pub const SMUL: usize = 36;
    pub const RMSO: usize = 43;
    pub const RMUL: usize = 44;
    pub const SMAM: usize = 151;
    pub const RMAM: usize = 152;
    pub const ENACS: usize = 155;
    pub const SGR: usize = 131;
    pub const UC: usize = 136;
    pub const HPA: usize = 8;
    pub const VPA: usize = 127;
    pub const SGR0: usize = 39;
    pub const SETAF: usize = 359;
    pub const SETAB: usize = 360;
    pub const FLASH: usize = 45;
    pub const CBT: usize = 0;
    pub const BEL: usize = 1;
    pub const CLEAR: usize = 5;
    pub const ED: usize = 7;
    pub const EL: usize = 6;
    pub const ICH: usize = 108;
    pub const DCH: usize = 105;
    pub const CSR: usize = 3;
    pub const CUP: usize = 10;
    pub const CIVIS: usize = 13;
    pub const CNORM: usize = 16;
    pub const CVVIS: usize = 20;
    pub const KBS: usize = 55;
    pub const CUB: usize = 111;
    pub const CUF: usize = 112;
    pub const CUU: usize = 114;
    pub const RI: usize = 130;
    pub const INDN: usize = 109;
    pub const RIN: usize = 113;
    pub const SMPCH: usize = 379;
    pub const RMPCH: usize = 380;
    pub const FSL: usize = 47;
    pub const DSL: usize = 23;
    pub const HTS: usize = 132;
    pub const TSL: usize = 135;
    pub const NEL: usize = 103;
    pub const IND: usize = 129;
    pub const HT: usize = 134;
    pub const IP: usize = 54;
    pub const IPROG: usize = 138;
    pub const MC0: usize = 118;
    pub const MC5P: usize = 144;
}

/// Boolean-capability indices (compiled order).
mod bcap {
    pub const BW: usize = 0;
    pub const AM: usize = 1;
    pub const XENL: usize = 4;
    pub const EO: usize = 5;
    pub const GN: usize = 6;
    pub const HC: usize = 7;
    pub const KM: usize = 8;
    pub const HS: usize = 9;
    pub const MIR: usize = 13;
    pub const MSGR: usize = 14;
    pub const OS: usize = 15;
    pub const XT: usize = 17;
    pub const HZ: usize = 18;
    pub const UL: usize = 19;
    pub const XON: usize = 20;
    pub const NXON: usize = 21;
}

/// A parsed terminfo entry.
#[derive(Debug, Default)]
pub struct TermInfo {
    strings: Vec<Option<Vec<u8>>>,
    bools: Vec<u8>,
}

impl TermInfo {
    /// Parse a compiled terminfo file's bytes.
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 12 {
            return None;
        }
        let magic = u16::from_le_bytes([data[0], data[1]]);
        let num_size = match magic {
            MAGIC_16 => 2usize,
            MAGIC_32 => 4usize,
            _ => return None,
        };
        let u16at = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]) as usize;
        let name_size = u16at(2);
        let bool_count = u16at(4);
        let num_count = u16at(6);
        let str_count = u16at(8);
        let str_size = u16at(10);

        let mut pos = 12usize.checked_add(name_size)?.checked_add(bool_count)?;
        if (name_size + bool_count) % 2 != 0 {
            pos += 1; // even_boundary() pad
        }
        pos = pos.checked_add(num_count.checked_mul(num_size)?)?;
        if pos + str_count * 2 + str_size > data.len() {
            return None;
        }
        let bools = data[12 + name_size..12 + name_size + bool_count].to_vec();
        let offs: Vec<i16> = (0..str_count)
            .map(|i| {
                let o = pos + 2 * i;
                i16::from_le_bytes([data[o], data[o + 1]])
            })
            .collect();
        pos += 2 * str_count;
        let table = &data[pos..pos + str_size];

        let mut strings = Vec::with_capacity(str_count);
        for &v in &offs {
            if v < 0 {
                strings.push(None); // -1 absent, -2 cancelled
                continue;
            }
            let start = v as usize;
            if start >= str_size {
                strings.push(None);
                continue;
            }
            let end = table[start..]
                .iter()
                .position(|&b| b == 0)
                .map(|e| start + e)
                .unwrap_or(str_size);
            strings.push(Some(table[start..end].to_vec()));
        }
        Some(Self { strings, bools })
    }

    /// Raw string capability by compiled index.
    pub fn str_at(&self, index: usize) -> Option<&[u8]> {
        self.strings.get(index).and_then(|s| s.as_deref())
    }

    /// Boolean capability by compiled index; `None` when the file is too
    /// short to carry it.  Values other than zero count as set, matching
    /// C truthiness of `tigetflag` (including cancelled entries).
    pub fn flag_at(&self, index: usize) -> Option<bool> {
        self.bools.get(index).map(|&v| v != 0)
    }
}

/// Capability name lookup table (terminfo cap name -> compiled index).
pub fn cap_index(name: &str) -> Option<usize> {
    Some(match name {
        "cbt" => cap::CBT,
        "bel" => cap::BEL,
        "cr" => cap::CR,
        "clear" => cap::CLEAR,
        "csr" => cap::CSR,
        "hpa" => cap::HPA,
        "cup" => cap::CUP,
        "cud1" => cap::CUD1,
        "home" => cap::HOME,
        "cub1" => cap::CUB1,
        "civis" => cap::CIVIS,
        "cnorm" => cap::CNORM,
        "cvvis" => cap::CVVIS,
        "cuf1" => cap::CUF1,
        "cuu1" => cap::CUU1,
        "dch1" => cap::DCH,
        "ed" => cap::ED,
        "el" => cap::EL,
        "ich1" => cap::ICH,
        "flash" => cap::FLASH,
        "fsl" => cap::FSL,
        "dsl" => cap::DSL,
        "hts" => cap::HTS,
        "tsl" => cap::TSL,
        "nel" => cap::NEL,
        "ind" => cap::IND,
        "ht" => cap::HT,
        "ip" => cap::IP,
        "iprog" => cap::IPROG,
        "mc0" => cap::MC0,
        "mc5p" => cap::MC5P,
        "smacs" => cap::SMACS,
        "rmacs" => cap::RMACS,
        "enacs" => cap::ENACS,
        "smcup" => cap::SMCUP,
        "rmcup" => cap::RMCUP,
        "smkx" => cap::SMXX,
        "rmkx" => cap::RMXX,
        "invis" => cap::INVIS,
        "prot" => cap::PROT,
        "blink" => cap::BLINK,
        "bold" => cap::BOLD,
        "dim" => cap::DIM,
        "rev" => cap::REV,
        "smso" => cap::SMSO,
        "smul" => cap::SMUL,
        "rmul" => cap::RMUL,
        "rmso" => cap::RMSO,
        "smam" => cap::SMAM,
        "rmam" => cap::RMAM,
        "sgr" => cap::SGR,
        "sgr0" => cap::SGR0,
        "setaf" => cap::SETAF,
        "setab" => cap::SETAB,
        "uc" => cap::UC,
        "vpa" => cap::VPA,
        "cub" => cap::CUB,
        "cuf" => cap::CUF,
        "cuu" => cap::CUU,
        "ri" => cap::RI,
        "indn" => cap::INDN,
        "rin" => cap::RIN,
        "smpch" => cap::SMPCH,
        "rmpch" => cap::RMPCH,
        "kbs" => cap::KBS,
        _ => return None,
    })
}

/// Boolean capability name -> compiled index.
pub fn flag_index(name: &str) -> Option<usize> {
    Some(match name {
        "bw" => bcap::BW,
        "am" => bcap::AM,
        "xenl" => bcap::XENL,
        "eo" => bcap::EO,
        "gn" => bcap::GN,
        "hc" => bcap::HC,
        "km" => bcap::KM,
        "hs" => bcap::HS,
        "mir" => bcap::MIR,
        "msgr" => bcap::MSGR,
        "os" => bcap::OS,
        "xt" => bcap::XT,
        "hz" => bcap::HZ,
        "ul" => bcap::UL,
        "xon" => bcap::XON,
        "nxon" => bcap::NXON,
        _ => return None,
    })
}

/// Candidate directories for terminfo entries, in ncurses search order.
fn terminfo_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(t) = std::env::var("TERMINFO") {
        if !t.is_empty() {
            dirs.push(PathBuf::from(t));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            dirs.push(Path::new(&home).join(".terminfo"));
        }
    }
    dirs.push(PathBuf::from("/etc/terminfo"));
    dirs.push(PathBuf::from("/lib/terminfo"));
    dirs.push(PathBuf::from("/usr/share/terminfo"));
    dirs
}

/// Outcome of looking up a terminal name.
pub enum Lookup {
    /// Entry found and parsed.
    Found(TermInfo),
    /// No terminfo file exists for the name.
    Missing,
    /// A file exists but could not be parsed.
    Corrupt,
}

/// Locate and parse the terminfo entry for `term`.
pub fn lookup(term: &str) -> Lookup {
    if term.is_empty() || term.contains('/') || term.contains('\0') {
        return Lookup::Missing;
    }
    let c = term.as_bytes()[0] as char;
    let mut saw_file = false;
    for dir in terminfo_dirs() {
        for candidate in [dir.join(c.to_string()).join(term), dir.join(term)] {
            if let Ok(data) = fs::read(&candidate) {
                saw_file = true;
                if let Some(ti) = TermInfo::parse(&data) {
                    return Lookup::Found(ti);
                }
            }
        }
    }
    if saw_file {
        Lookup::Corrupt
    } else {
        Lookup::Missing
    }
}

/// Locate and parse the terminfo entry for `term`, or `None`.
pub fn load(term: &str) -> Option<TermInfo> {
    match lookup(term) {
        Lookup::Found(ti) => Some(ti),
        _ => None,
    }
}
