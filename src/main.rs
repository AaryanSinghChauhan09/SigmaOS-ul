// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! ul — thin CLI entry point.
//!
//! The library lives in `src/lib.rs`; this binary wires argv, terminfo
//! resolution and file/stdin input.

use sigmaos_ul::terminfo;
use sigmaos_ul::Ul;
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};

const USAGE: &str = "\
Usage:
 ul [options] [<file> ...]

Do underlining.

Options:
 -t, -T, --terminal TERMINAL  override the TERM environment variable
 -i, --indicated              underlining is indicated via a separate line
 -h, --help                   display this help
 -V, --version                display version

For more details see ul(1).
";

/// Whether the active locale uses a UTF-8 codeset.  `locale charmap`
/// performs the same setlocale resolution (including archive aliases such
/// as `en_IN` -> `en_IN.utf8`); the env-name check is the fallback.
fn is_utf8_locale() -> bool {
    if let Ok(out) = std::process::Command::new("locale").arg("charmap").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            return s.contains("utf-8") || s.contains("utf8");
        }
    }
    for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Ok(v) = env::var(var) {
            if !v.is_empty() {
                let l = v.to_ascii_lowercase();
                return l.contains("utf-8") || l.contains("utf8");
            }
        }
    }
    false
}

/// `strerror(3)` text for an `io::Error`, without Rust's "(os error N)".
fn io_errmsg(e: &io::Error) -> String {
    let s = e.to_string();
    if let Some(idx) = s.rfind(" (os error ") {
        s[..idx].to_string()
    } else {
        s
    }
}

fn main() {
    let mut termtype = env::var("TERM").ok();
    let mut opt_terminal = false;
    let mut indicated = false;
    let mut files: Vec<String> = Vec::new();

    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            files.extend(args[i + 1..].iter().cloned());
            break;
        }
        match a.as_str() {
            "-i" | "--indicated" => indicated = true,
            "-t" | "-T" | "--terminal" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("ul: option '{}' requires an argument", a);
                    eprintln!("Try 'ul --help' for more information.");
                    std::process::exit(1);
                }
                termtype = Some(args[i].clone());
                opt_terminal = true;
            }
            "-h" | "--help" => {
                print!("{}", USAGE);
                return;
            }
            "-V" | "--version" => {
                println!("ul (sigmaos) 0.1.0");
                return;
            }
            _ if a.starts_with("--terminal=") => {
                termtype = Some(a["--terminal=".len()..].to_string());
                opt_terminal = true;
            }
            _ if a.starts_with('-') && a.len() > 1 => {
                // clustered short options: -it xterm, -ti xterm etc.
                let chars: Vec<char> = a[1..].chars().collect();
                let mut j = 0;
                while j < chars.len() {
                    match chars[j] {
                        'i' => indicated = true,
                        't' | 'T' => {
                            let rest: String = chars[j + 1..].iter().collect();
                            if !rest.is_empty() {
                                termtype = Some(rest);
                            } else {
                                i += 1;
                                if i >= args.len() {
                                    eprintln!("ul: option requires an argument -- '{}'", chars[j]);
                                    eprintln!("Try 'ul --help' for more information.");
                                    std::process::exit(1);
                                }
                                termtype = Some(args[i].clone());
                            }
                            opt_terminal = true;
                            break;
                        }
                        'V' => {
                            println!("ul (sigmaos) 0.1.0");
                            return;
                        }
                        'h' => {
                            print!("{}", USAGE);
                            return;
                        }
                        other => {
                            eprintln!("ul: invalid option -- '{}'", other);
                            eprintln!("Try 'ul --help' for more information.");
                            std::process::exit(1);
                        }
                    }
                    j += 1;
                }
            }
            _ => files.push(a.clone()),
        }
        i += 1;
    }

    // setupterm(): resolve terminfo, falling back to "dumb".
    // ret=1 ok; ret=0 unknown (silent unless -t/-T); ncurses treats
    // unparseable entries as unknown, matching Lookup::Corrupt here.
    let mut ti = None;
    let mut term_missing = false;
    if let Some(t) = termtype.as_deref() {
        match terminfo::lookup(t) {
            terminfo::Lookup::Found(entry) => ti = Some(entry),
            terminfo::Lookup::Corrupt | terminfo::Lookup::Missing => term_missing = true,
        }
    } else {
        term_missing = true;
    }
    if ti.is_none() {
        if term_missing && opt_terminal {
            if let Some(t) = &termtype {
                eprintln!("ul: terminal `{}' is not known, defaulting to `dumb'", t);
            }
        }
        ti = terminfo::load("dumb");
    }

    let utf8 = is_utf8_locale();
    let mut ul = Ul::new(ti.as_ref(), indicated, utf8);
    let stdout = io::stdout();
    let mut out = stdout.lock();

    let mut had_escape_error = false;
    if files.is_empty() {
        let mut data = Vec::new();
        if io::stdin().read_to_end(&mut data).is_ok() {
            ul.filter_bytes(&data, utf8);
        }
    } else {
        for path in &files {
            match File::open(path) {
                Ok(mut f) => {
                    let mut data = Vec::new();
                    if f.read_to_end(&mut data).is_ok() {
                        ul.filter_bytes(&data, utf8);
                    }
                }
                Err(e) => {
                    eprintln!("ul: cannot open {}: {}", path, io_errmsg(&e));
                    std::process::exit(1);
                }
            }
        }
    }

    let _ = out.write_all(&ul.take_output());
    let _ = out.flush();

    if let Some((esc, ch)) = ul.escape_error() {
        had_escape_error = true;
        eprintln!(
            "ul: unknown escape sequence in input: {:o}, {:o}",
            esc, ch as u32
        );
    }
    if had_escape_error {
        std::process::exit(1);
    }
}
