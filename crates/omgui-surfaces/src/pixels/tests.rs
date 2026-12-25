use super::*;

#[test]
fn png_round_trips_and_reports_its_size() {
    let img = RgbaImage::filled(3, 2, [10, 20, 30, 255]);
    let png = img.to_png().unwrap();
    assert_eq!(png_size(&png), Some((3, 2)));
    assert_eq!(image_size(&png).unwrap(), (3, 2));
    assert_eq!(decode_png(&png).unwrap(), img);
    assert_eq!(png_size(b"GIF89a"), None);
}

#[test]
fn chrome_jpeg_with_one_scan_per_component_keeps_its_colors() {
    let jpeg = include_bytes!("../../tests/fixtures/chrome-noninterleaved-red.jpg");
    let [r, g, b, a] = decode_jpeg(jpeg).unwrap().pixel(160, 120).unwrap();
    assert!(r > 240 && g < 15 && b < 15 && a == 255, "decoded {:?}", [r, g, b, a]);
}

#[test]
fn overlapping_rows_copy_from_the_original_picture() {
    let mut image = RgbaImage { width: 3, height: 3, data: (0..36).collect() };
    for (x, y) in [(1, 1), (0, 0)] {
        let region = Rect { x, y, width: 2, height: 2 };
        let src = Rect { x: 1 - x, y: 1 - y, ..region };
        let mut expected = image.clone();
        expected.blit(region, &image.crop(src)).unwrap();
        image.copy_rect(src.x, src.y, region);
        assert_eq!(image, expected);
    }
}
