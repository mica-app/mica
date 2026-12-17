//! Even volume between videos: YouTube tags every variant of an HLS master with
//! `YT-EXT-ABSOLUTE-LOUDNESS=<LUFS>`. Loud videos are turned down to the reference level and
//! quiet ones are left alone (never louder than the person's own volume).

/// YouTube's reference loudness.
pub const TARGET_LUFS: f64 = -14.0;

const TAG: &str = "YT-EXT-ABSOLUTE-LOUDNESS=";

/// The loudness of the first `EXT-X-STREAM-INF` that carries a sane value.
pub fn master_lufs(master: &str) -> Option<f64> {
    master
        .lines()
        .filter(|l| l.starts_with("#EXT-X-STREAM-INF:"))
        .filter_map(|l| {
            let rest = &l[l.find(TAG)? + TAG.len()..];
            let v: f64 = rest.split(',').next()?.trim_matches('"').parse().ok()?;
            (-80.0..=10.0).contains(&v).then_some(v)
        })
        .next()
}

/// Multiplier for `AVPlayer.volume`, in (0, 1]: 1.0 when the loudness is unknown or at or
/// below the target.
pub fn gain(lufs: Option<f64>) -> f32 {
    lufs.map_or(1.0, |l| {
        10f64
            .powf((TARGET_LUFS - l).min(0.0) / 20.0)
            .clamp(0.0, 1.0) as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inf(extra: &str) -> String {
        format!(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"avc1.4D401F\",{extra}\nhttps://x/v.m3u8\n"
        )
    }

    #[test]
    fn reads_the_tag() {
        assert_eq!(
            master_lufs(&inf("YT-EXT-ABSOLUTE-LOUDNESS=-8.410,RESOLUTION=1x1")),
            Some(-8.41)
        );
        assert_eq!(
            master_lufs(&inf("YT-EXT-ABSOLUTE-LOUDNESS=-17.940")),
            Some(-17.94)
        );
        assert_eq!(master_lufs(&inf("RESOLUTION=1x1")), None);
    }

    #[test]
    fn ignores_nonsense() {
        for bad in ["nan", "inf", "-1000", "99", "abc", ""] {
            assert_eq!(
                master_lufs(&inf(&format!("YT-EXT-ABSOLUTE-LOUDNESS={bad}"))),
                None,
                "{bad}"
            );
        }
    }

    #[test]
    fn only_turns_down() {
        assert_eq!(gain(None), 1.0);
        assert_eq!(gain(Some(-14.0)), 1.0);
        assert_eq!(gain(Some(-35.1)), 1.0);
        assert!((gain(Some(-8.0)) - 0.501).abs() < 0.001);
        assert!((gain(Some(-2.0)) - 0.251).abs() < 0.001);
        assert!(gain(Some(10.0)) > 0.0);
    }
}
