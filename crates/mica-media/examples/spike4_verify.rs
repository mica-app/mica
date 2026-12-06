//! Read-only metadata check through AVAsset (no playback, no decoding): spike4_verify <file>
#[cfg(target_os = "macos")]
fn main() {
    use objc2_av_foundation::*;
    use objc2_foundation::{NSString, NSURL};
    let path = std::env::args().nth(1).expect("file");
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let (playable, readable) = (asset.isPlayable(), asset.isReadable());
        println!("playable {playable} readable {readable}");
        let d = asset.duration();
        println!(
            "duration {:.3}s",
            d.value as f64 / d.timescale.max(1) as f64
        );
        #[allow(deprecated)]
        for t in asset.tracks().iter() {
            let mt = t.mediaType();
            let tr = t.timeRange();
            println!(
                "track {} id={} dur={:.3}s enabled={}",
                mt,
                t.trackID(),
                tr.duration.value as f64 / tr.duration.timescale.max(1) as f64,
                t.isEnabled()
            );
        }
        #[allow(deprecated)]
        for it in asset.metadata().iter() {
            let id = it.identifier().map(|s| s.to_string()).unwrap_or_default();
            let sv = it.stringValue().map(|s| s.to_string());
            let dt = it.dataType().map(|s| s.to_string()).unwrap_or_default();
            let blen = it.dataValue().map(|d| d.len()).unwrap_or(0);
            println!("meta {id} type={dt} str={sv:?} data_bytes={blen}");
        }
        #[allow(deprecated)]
        {
            let locs = asset.availableChapterLocales();
            let groups = locs
                .firstObject()
                .map(|l| {
                    asset.chapterMetadataGroupsWithTitleLocale_containingItemsWithCommonKeys(
                        &l, None,
                    )
                })
                .unwrap_or_default();
            println!("chapters via AVAsset: {}", groups.len());
            for g in groups.iter() {
                let tr = g.timeRange();
                let title = g
                    .items()
                    .iter()
                    .filter_map(|i| i.stringValue())
                    .next()
                    .map(|s| s.to_string());
                println!(
                    "  chapter @{:.3}s {:?}",
                    tr.start.value as f64 / tr.start.timescale.max(1) as f64,
                    title
                );
            }
        }
        #[allow(deprecated)]
        let n = asset.availableChapterLocales().len();
        println!("available chapter locales: {n}");
    }
}
#[cfg(not(target_os = "macos"))]
fn main() {}
