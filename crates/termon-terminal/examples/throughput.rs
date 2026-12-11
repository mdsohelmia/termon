//! Measures parsing throughput and snapshot cost. Run in release:
//! `cargo run --release -p termon-terminal --example throughput`

use std::time::Instant;

use termon_terminal::{DEFAULT_SCROLLBACK, GridSize, Palette, Terminal};

fn sample() -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..2000 {
        // `ls --color` style, a log line, and 256-colour text.
        out.extend_from_slice(
            format!(
                "\x1b[01;34mdirectory-{i}\x1b[0m  file-{i}.txt  \x1b[01;32mscript-{i}.sh\x1b[0m\r\n\
                 2026-12-11T12:00:{:02} INFO request id={i} path=/api/v1/items status=200 took=12ms\r\n\
                 \x1b[38;5;{}mcolour {i}\x1b[0m \x1b[48;2;30;30;30mtruecolour background\x1b[0m\r\n",
                i % 60,
                i % 256
            )
            .as_bytes(),
        );
    }
    out
}

fn main() {
    let chunk = sample();
    let mut term = Terminal::new(
        GridSize::new(200, 50),
        DEFAULT_SCROLLBACK,
        Palette::default(),
    );
    let total = 64 * 1024 * 1024;
    let start = Instant::now();
    let mut fed = 0;
    while fed < total {
        // Fed in 64 KiB pieces, as the session sends them.
        for piece in chunk.chunks(64 * 1024) {
            term.advance(piece);
        }
        fed += chunk.len();
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "parse: {:.0} MiB/s ({} MiB in {:.2}s)",
        fed as f64 / secs / 1048576.,
        fed / 1048576,
        secs
    );

    let frames = 2000;
    let start = Instant::now();
    let mut runs = 0;
    for _ in 0..frames {
        runs += std::hint::black_box(term.screen())
            .lines
            .iter()
            .map(|l| l.runs.len())
            .sum::<usize>();
    }
    let per = start.elapsed().as_secs_f64() / f64::from(frames);
    println!(
        "snapshot 200x50: {:.1} µs per frame ({} runs per frame)",
        per * 1e6,
        runs / frames as usize
    );
}
