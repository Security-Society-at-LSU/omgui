use super::*;

#[test]
fn random_hex_encodes_two_digits_per_byte() {
    let value = random_hex(16);
    assert_eq!(value.len(), 32);
    assert_ne!(value, random_hex(16));
    assert!(value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
}
