//! Takeout CSV and OPML importers on arbitrary bytes: never panic, and every planned
//! channel has a valid id and a bounded title.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mica_store::import;

fuzz_target!(|data: &[u8]| {
    for plan in [import::takeout_csv(data), import::opml(data)].into_iter().flatten() {
        for c in &plan.channels {
            assert!(c.id.len() == 24 && c.id.starts_with("UC"), "bad id kept");
            assert!(c.title.chars().count() <= import::MAX_TITLE_CHARS, "title not capped");
        }
    }
});
