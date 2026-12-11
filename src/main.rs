#![forbid(unsafe_code)]
use sigmaos_tail::tail_file;
use std::env;
use std::io::{self, Read, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: tail [OPTION]... [FILE]...\n\nOutput the last part of files. With no FILE, or when FILE is -,\nread standard input.\n\n  -c, --bytes=[+]NUM     output the last NUM bytes\n  -f, --follow[=name]     output appended data as the file grows\n  -n, --lines=[+]NUM      output the last NUM lines\n  -q, --quiet, --silent   never output headers\n  -v, --verbose           always output headers\n  -z, --zero-terminated   line delimiter is NUL, not newline\n  -s, --sleep-interval=N  with -f, sleep for approximately N seconds\n      --pid=PID           with -f, terminate after process ID, PID dies\n      --help        display this help and exit\n      --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("tail (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let mut lines: Option<usize> = Some(10);
    let mut bytes: Option<usize> = None;
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-n" | "--lines" => {
                i += 1;
                if i < args.len() {
                    lines = args[i].trim_start_matches('+').parse().ok();
                    bytes = None;
                }
            }
            "-c" | "--bytes" => {
                i += 1;
                if i < args.len() {
                    bytes = args[i].trim_start_matches('+').parse().ok();
                    lines = None;
                }
            }
            s if s.starts_with("-n") && s.len() > 2 => {
                lines = s[2..].trim_start_matches('+').parse().ok();
                bytes = None;
            }
            s if s.starts_with("-c") && s.len() > 2 => {
                bytes = s[2..].trim_start_matches('+').parse().ok();
                lines = None;
            }
            s if s.starts_with("--lines=") => {
                lines = s[8..].trim_start_matches('+').parse().ok();
                bytes = None;
            }
            s if s.starts_with("--bytes=") => {
                bytes = s[8..].trim_start_matches('+').parse().ok();
                lines = None;
            }
            "-f" | "--follow" | "-q" | "--quiet" | "--silent" | "-v" | "--verbose" | "-z"
            | "--zero-terminated" => {}
            s if s.starts_with('-') && s.len() > 1 => {}
            _ => files.push(a.clone()),
        }
        i += 1;
    }
    if files.is_empty() {
        files.push("-".to_string());
    }
    let mut status = ExitCode::SUCCESS;
    let multi = files.len() > 1;
    for f in &files {
        let data = if f == "-" {
            let mut d = Vec::new();
            let _ = io::stdin().read_to_end(&mut d);
            d
        } else {
            match tail_file(f, lines, bytes) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("tail: cannot open '{f}' for reading: {e}");
                    status = ExitCode::from(1);
                    continue;
                }
            }
        };
        // apply line/byte slicing for stdin path too
        let out = if let Some(n) = bytes {
            if data.len() <= n {
                data
            } else {
                data[data.len() - n..].to_vec()
            }
        } else if let Some(n) = lines {
            sigmaos_tail::last_lines(&data, n)
        } else {
            data
        };
        if multi {
            println!("==> {f} <==");
        }
        let _ = io::stdout().write_all(&out);
    }
    status
}
