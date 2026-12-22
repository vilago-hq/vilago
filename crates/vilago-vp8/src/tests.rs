use super::*;

#[test]
fn only_full_i420_frames_reach_the_encoder() {
    let mut encoder = Encoder::new().unwrap();
    let mut pixels = vec![128; 384 * 384 * 3 / 2];
    assert!(encoder.encode(&mut pixels[1..]).is_err());
    for i in 0..21 {
        pixels[..384 * 384].fill(if i % 2 == 0 { 32 } else { 200 });
        let packet = encoder.encode(&mut pixels).unwrap();
        assert_eq!(packet[0] & 1 == 0, i % 10 == 0);
        assert_ne!(packet[0] & 16, 0);
    }
}
