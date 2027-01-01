use std::io::Result;

const LEVEL: i32 = 3;
const WINDOW_LOG: u32 = 23;

pub fn pack(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut zstd = zstd::bulk::Compressor::new(LEVEL)?;
    zstd.long_distance_matching(true)?;
    zstd.window_log(WINDOW_LOG)?;
    let mut packed = zstd.compress(bytes)?;
    packed.shrink_to_fit();
    Ok(packed)
}

pub fn unpack(packed: &[u8], most: u64) -> Result<Vec<u8>> {
    zstd::bulk::decompress(packed, most as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pack_finds_text_repeated_megabytes_apart_and_never_opens_past_its_limit() {
        let mut seed = 7u32;
        let once: Vec<u8> = (0..1 << 20)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let apart = [once.as_slice(), &vec![b' '; 6 << 20], &once].concat();
        let packed = pack(&apart).unwrap();
        assert!(packed.len() < once.len() * 11 / 10, "{}", packed.len());
        assert!(unpack(&packed, 8 << 20).unwrap() == apart);
        assert!(unpack(&packed, 7 << 20).is_err());
    }
}
