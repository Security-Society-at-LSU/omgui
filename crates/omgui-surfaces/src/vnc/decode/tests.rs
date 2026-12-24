use super::*;

#[test]
fn zrle_keeps_partial_tiles_in_their_columns_and_rejects_invalid_runs() {
    let mut data = vec![1, 1, 2, 3, 128, 4, 5, 6, 63, 2, 1, 2, 3, 4, 5, 6];
    data.extend([0x55; 8]);
    data.extend([130, 1, 2, 3, 4, 5, 6, 129, 0]);
    let mut pixels = vec![[0; BPP]; 65 * 65];
    decode_zrle_tiles(&data, 65, &mut pixels).unwrap();
    for (i, pixel) in pixels.iter().enumerate() {
        let second = i % 65 == 64 || (i / 65 == 64 && i % 65 % 2 == 1);
        assert_eq!(*pixel, if second { [4, 5, 6, 255] } else { [1, 2, 3, 255] });
    }
    let mut tile = [[0; BPP]; 256];
    decode_zrle_tiles(&[128, 1, 2, 3, 255, 0], 16, &mut tile).unwrap();
    assert_eq!(tile, [[1, 2, 3, 255]; 256]);
    *data.last_mut().unwrap() = 1;
    assert_eq!(decode_zrle_tiles(&data, 65, &mut pixels).unwrap_err(), protocol("ZRLE run past the end of a tile"));
}
