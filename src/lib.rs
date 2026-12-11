//! tail — output the last part of files.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// Read the last `n` lines from data.
pub fn last_lines(data: &[u8], n: usize) -> Vec<u8> {
    if n == 0 {
        return Vec::new();
    }
    // count newlines from end
    let mut count = 0usize;
    let mut start = data.len();
    for (i, &b) in data.iter().enumerate().rev() {
        if b == b'\n' {
            count += 1;
            if count == n + 1 {
                // the newline at i ends the (n+1)th line from end; output starts after it
                start = i + 1;
                break;
            }
        }
        if i == 0 && count <= n {
            start = 0;
        }
    }
    if count <= n {
        // fewer than n+1 newlines: output everything
        return data.to_vec();
    }
    data[start..].to_vec()
}

/// Read the last `n` bytes.
pub fn last_bytes(data: &[u8], n: usize) -> Vec<u8> {
    if data.len() <= n {
        data.to_vec()
    } else {
        data[data.len() - n..].to_vec()
    }
}

/// Read file efficiently: last lines/bytes via seek when possible.
pub fn tail_file(path: &str, lines: Option<usize>, bytes: Option<usize>) -> io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len() as usize;
    // For simplicity read whole file (files are small in tests).
    // Optimization: seek from end for bytes.
    if let Some(n) = bytes {
        let take = n.min(len);
        f.seek(SeekFrom::End(-(take as i64)))?;
        let mut buf = vec![0u8; take];
        f.read_exact(&mut buf)?;
        return Ok(buf);
    }
    let mut data = Vec::with_capacity(len);
    f.read_to_end(&mut data)?;
    if let Some(n) = lines {
        Ok(last_lines(&data, n))
    } else {
        Ok(data)
    }
}
