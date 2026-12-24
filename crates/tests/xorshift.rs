// Fixed seeds and case numbers make failures reproducible on every target.
pub const CASES: usize = 2_048;

pub fn xorshift64(mut seed: u64) -> impl FnMut() -> u64 {
    assert_ne!(seed, 0);
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    }
}
