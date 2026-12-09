// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for ul.

use sigmaos_ul::terminfo::{self, Lookup};
use sigmaos_ul::{run, Ul};

fn xterm() -> terminfo::TermInfo {
    match terminfo::lookup("xterm") {
        Lookup::Found(ti) => ti,
        _ => panic!("xterm terminfo not available"),
    }
}

#[test]
fn literal_underscore_passes_through() {
    // Arrange
    let ti = xterm();
    let input = b"_x_\n";

    // Act
    let out = run(input, Some(&ti), false, true);

    // Assert — no prior char to overstrike, so underscores stay literal
    assert_eq!(out, b"_x_\n");
}

#[test]
fn backspace_underscore_overstrike_underlines() {
    // Arrange — nroff style: x, BS, _ underlines the x
    let ti = xterm();
    let input = b"x\x08_\n";

    // Act
    let out = run(input, Some(&ti), false, true);

    // Assert — smul x rmul \n on xterm
    assert_eq!(out, b"\x1b[4mx\x1b[24m\n");
}

#[test]
fn plain_text_passes_through() {
    // Arrange
    let ti = xterm();
    let input = b"hello world\n";

    // Act
    let out = run(input, Some(&ti), false, true);

    // Assert
    assert_eq!(out, b"hello world\n");
}

#[test]
fn bold_overstrike_marks_mode() {
    // Arrange — same char twice = bold
    let ti = xterm();
    let input = b"x\x08x\n";

    // Act
    let out = run(input, Some(&ti), false, true);

    // Assert — bold enters before x, resets after
    assert_eq!(out, b"\x1b[1mx\x1b(B\x1b[m\n");
}

#[test]
fn indicated_mode_prints_attribute_line() {
    // Arrange
    let ti = xterm();
    let input = b"x\x08_\n";

    // Act
    let out = run(input, Some(&ti), true, true);

    // Assert — underline char 'x' then a '_' indicator line
    assert_eq!(out, b"x\n_\n");
}

#[test]
fn escape_sequences_move_half_lines() {
    // Arrange — ESC 8/9 are nroff half-line motions
    let ti = xterm();
    let input = b"a\x1b8b\n";

    // Act
    let mut ul = Ul::new(Some(&ti), false, true);
    ul.filter_bytes(input, true);
    let out = ul.take_output();

    // Assert — must not panic and must emit something
    assert!(!out.is_empty());
}

#[test]
fn unknown_terminal_falls_back_to_dumb() {
    // Arrange — dumb has almost no capabilities
    let input = b"x\x08_\n";

    // Act
    let out = run(input, None, false, true);

    // Assert — no smul/rmul emitted without terminfo
    assert_eq!(out, b"x\n");
}

#[test]
fn terminfo_parser_reads_xterm() {
    // Arrange
    match terminfo::lookup("xterm") {
        Lookup::Found(ti) => {
            // Act + Assert — known capability values
            let smul = ti.str_at(36).expect("smul present");
            assert_eq!(smul, b"\x1b[4m");
        }
        _ => panic!("xterm terminfo not found"),
    }
}
