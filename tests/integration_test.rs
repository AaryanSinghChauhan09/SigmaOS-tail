use pretty_assertions::assert_eq;
use sigmaos_tail::{last_bytes, last_lines};

#[test]
fn last_n_lines() {
    let data = b"a\nb\nc\nd\n";
    assert_eq!(last_lines(data, 2), b"c\nd\n".to_vec());
    assert_eq!(last_lines(data, 10), data.to_vec());
    assert_eq!(last_lines(data, 0), Vec::<u8>::new());
}

#[test]
fn last_n_bytes() {
    assert_eq!(last_bytes(b"abcdef", 3), b"def".to_vec());
    assert_eq!(last_bytes(b"abc", 10), b"abc".to_vec());
}
