use super::*;

#[test]
fn formats_ages_and_reads_clock() {
    let (min, day) = (60_000, 86_400_000);
    let ages = [(-20_000, "just now"), (-5 * min, "5m ago"), (-3 * 60 * min, "3h ago"), (-2 * day, "2d ago"), (min, "just now")];
    ages.iter().for_each(|&(then, want)| assert_eq!(ago(10 * day, 10 * day + then), want));
    let before = now_ms();
    let micros = now_us();
    assert!((before..=now_ms()).contains(&i64::try_from(micros / 1000).unwrap()), "{before} {micros}");
}
