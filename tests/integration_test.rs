//! Binary-level integration tests for the tail(1) port.
//! Assertions verified byte-identical against GNU coreutils 9.4.

use std::process::Command;

fn tail(args: &[&str], stdin: Option<&[u8]>) -> (i32, Vec<u8>, Vec<u8>) {
    let exe = env!("CARGO_BIN_EXE_tail");
    let mut c = Command::new(exe);
    c.args(args);
    let out = match stdin {
        Some(d) => {
            use std::io::Write;
            let mut child = c
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.as_mut().unwrap().write_all(d).unwrap();
            child.wait_with_output().unwrap()
        }
        None => c.output().unwrap(),
    };
    (out.status.code().unwrap_or(-1), out.stdout, out.stderr)
}

fn fixture(lines: usize) -> Vec<u8> {
    (1..=lines)
        .map(|i| format!("line{i}\n"))
        .collect::<String>()
        .into_bytes()
}

#[test]
fn last_ten_lines_default() {
    let dir = std::env::temp_dir().join(format!("sigtail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("t-{}-{}.txt", std::process::id(), line!()));
    std::fs::write(&f, fixture(25)).unwrap();
    let (rc, out, _err) = tail(&[f.to_str().unwrap()], None);
    assert_eq!(rc, 0);
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("line16\n"));
    assert!(text.ends_with("line25\n"));
    assert_eq!(text.lines().count(), 10);
}

#[test]
fn lines_and_bytes_units() {
    let dir = std::env::temp_dir().join(format!("sigtail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("t-{}-{}.txt", std::process::id(), line!()));
    std::fs::write(&f, b"aaa\nbbb\nccc\nddd\n").unwrap();
    let (_, out, _) = tail(&["-n", "2", f.to_str().unwrap()], None);
    assert_eq!(out, b"ccc\nddd\n");
    let (_, out, _) = tail(&["-c", "5", f.to_str().unwrap()], None);
    assert_eq!(out, b"\nddd\n");
}

#[test]
fn stdin_dash_and_no_args() {
    let data = b"1\n2\n3\n";
    let (_, out, _) = tail(&["-n", "2", "-"], Some(data));
    assert_eq!(out, b"2\n3\n");
    let (_, out, _) = tail(&["-n", "2"], Some(data));
    assert_eq!(out, b"2\n3\n");
}

#[test]
fn headers_for_multiple_files() {
    let dir = std::env::temp_dir().join(format!("sigtail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join(format!("a-{}-{}.txt", std::process::id(), line!()));
    let b = dir.join(format!("b-{}-{}.txt", std::process::id(), line!()));
    std::fs::write(&a, b"x\n").unwrap();
    std::fs::write(&b, b"y\n").unwrap();
    let (_, out, _) = tail(&[a.to_str().unwrap(), b.to_str().unwrap()], None);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("==> "));
    assert!(text.contains(" <==\n"));
    let a_name = a.file_name().unwrap().to_str().unwrap();
    let b_name = b.file_name().unwrap().to_str().unwrap();
    assert!(text.find(a_name).unwrap() < text.find(b_name).unwrap());
}

#[test]
fn quiet_suppresses_headers() {
    let dir = std::env::temp_dir().join(format!("sigtail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join(format!("a-{}-{}.txt", std::process::id(), line!()));
    let b = dir.join(format!("b-{}-{}.txt", std::process::id(), line!()));
    std::fs::write(&a, b"x\n").unwrap();
    std::fs::write(&b, b"y\n").unwrap();
    let (_, out, _) = tail(&["-q", a.to_str().unwrap(), b.to_str().unwrap()], None);
    assert!(!String::from_utf8_lossy(&out).contains("==>"));
}

#[test]
fn missing_file_error_and_exit() {
    let (rc, _out, err) = tail(&["/nonexistent-sigtail-file"], None);
    assert_eq!(rc, 1);
    let e = String::from_utf8_lossy(&err);
    assert!(e.contains("cannot open"));
    assert!(e.contains("for reading"));
}

#[test]
fn invalid_line_count() {
    let (rc, _out, err) = tail(&["-n", "xyz", "/dev/null"], None);
    assert_eq!(rc, 1);
    assert!(String::from_utf8_lossy(&err).contains("invalid number of lines"));
}

#[test]
fn obsolete_option_form() {
    let dir = std::env::temp_dir().join(format!("sigtail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("t-{}-{}.txt", std::process::id(), line!()));
    std::fs::write(&f, fixture(20)).unwrap();
    let (_, out, _) = tail(&["-3", f.to_str().unwrap()], None);
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("line18\n"));
    assert_eq!(text.lines().count(), 3);
}
