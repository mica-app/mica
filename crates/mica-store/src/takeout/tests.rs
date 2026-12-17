use super::*;
use crate::testing::TempDb;
use std::io::Write;

const CH: &str = "UCsBjURrPoezykLs9EqgamOA";

fn vid(n: usize) -> String {
    format!("v{n:010}")
}

fn html_watch(id: &str, title: &str, channel: &str, date: &str, product: &str, ad: bool) -> String {
    let ads = if ad {
        "<b>Details:</b><br>&emsp;From Google Ads<br>"
    } else {
        ""
    };
    format!(
        r#"<div class="outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp"><div class="mdl-grid"><div class="header-cell mdl-cell mdl-cell--12-col"><p class="mdl-typography--title">{product}<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Watched <a href="https://www.youtube.com/watch?v={id}">{title}</a><br><a href="https://www.youtube.com/channel/{CH}">{channel}</a><br>{date}</div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1 mdl-typography--text-right"></div><div class="content-cell mdl-cell mdl-cell--12-col mdl-typography--caption"><b>Products:</b><br>&emsp;{product}<br>{ads}</div></div></div>"#
    )
}

fn html_file(entries: &[String]) -> String {
    format!(
        "<html><head><meta charset=\"utf-8\"></head><body><div class=\"mdl-grid\">{}</div></body></html>",
        entries.concat()
    )
}

fn html_search(q: &str, date: &str) -> String {
    format!(
        r#"<div class="outer-cell mdl-cell"><div class="mdl-grid"><div class="header-cell"><p class="mdl-typography--title">YouTube<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Searched for <a href="https://www.youtube.com/results?search_query={}">{q}</a><br>{date}</div></div></div>"#,
        q.replace(' ', "+")
    )
}

/// A zip with stored (uncompressed) entries: (name, bytes, is_link).
fn stored_zip(files: &[(&str, Vec<u8>, bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for (name, data, link) in files {
        let off = out.len() as u32;
        let crc = 0u32;
        let hdr = |out: &mut Vec<u8>, central: bool| {
            out.extend_from_slice(if central {
                &[0x50, 0x4b, 1, 2]
            } else {
                &[0x50, 0x4b, 3, 4]
            });
            if central {
                out.extend_from_slice(&[20, 0]);
            }
            out.extend_from_slice(&[20, 0, 0x00, 0x08, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
        };
        hdr(&mut out, false);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        hdr(&mut cd, true);
        cd.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mode: u32 = if *link {
            0o120777 << 16
        } else {
            0o100644 << 16
        };
        cd.extend_from_slice(&mode.to_le_bytes());
        cd.extend_from_slice(&off.to_le_bytes());
        cd.extend_from_slice(name.as_bytes());
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

fn put(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p
}

fn store(t: &TempDb) -> Store {
    Store::open(&t.path()).unwrap()
}

fn count(s: &Store, sql: &'static str) -> i64 {
    s.read(|c| Ok(c.query_row(sql, [], |r| r.get(0))?)).unwrap()
}

const SUBS: &str = "Channel Id,Channel Url,Channel Title\nUCsBjURrPoezykLs9EqgamOA,http://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA,Fireship\n";

fn sample_entries() -> Vec<String> {
    vec![
        html_watch("aaaaaaaaaaa", "Football highlights &amp; goals", "Goal TV", "Nov 5, 2023, 10:23:45 PM IST", "YouTube", false),
        html_watch("bbbbbbbbbbb", "Butter chicken recipe", "Hindi Kitchen", "Nov 4, 2023, 9:00:00 AM IST", "YouTube", false),
        html_watch("ccccccccccc", "An ad", "Brand", "Nov 4, 2023, 8:00:00 AM IST", "YouTube", true),
        html_watch("ddddddddddd", "A song", "Singer - Topic", "Nov 3, 2023, 8:00:00 AM IST", "YouTube Music", false),
        "<div class=\"outer-cell x\"><div class=\"mdl-grid\"><div class=\"header-cell\"><p class=\"mdl-typography--title\">YouTube<br></p></div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1\">Watched a video that has been removed<br>Nov 2, 2023, 8:00:00 AM IST</div></div></div>".into(),
        html_watch("eeeeeeeeeee", "Unreadable date", "Goal TV", "sometime", "YouTube", false),
        html_search("football tactics", "Nov 1, 2023, 8:00:00 AM IST"),
    ]
}

#[test]
fn a_zip_with_translated_names_is_understood_by_what_is_inside() {
    let z = stored_zip(&[
        ("Takeout/YouTube und YouTube Music/Verlauf/Wiedergabeverlauf.html", html_file(&sample_entries()).into_bytes(), false),
        ("Takeout/YouTube und YouTube Music/Abos/Abos.csv", SUBS.as_bytes().to_vec(), false),
        ("Takeout/YouTube und YouTube Music/Playlists/Meine Liste-Videos.csv", b"Video ID,Playlist Video Creation Timestamp\nfffffffffff,2023-10-05T10:11:12+00:00\nggggggggggg,2023-10-06T10:11:12+00:00\n".to_vec(), false),
        ("Takeout/Fotos/notes.html", b"<html>nothing here</html>".to_vec(), false),
        ("Takeout/evil.html", html_file(&sample_entries()).into_bytes(), true),
    ]);
    let t = TempDb::new("zip");
    let p = put(&t.dir, "takeout.zip", &z);
    let s = scan(&p, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        s,
        Summary {
            watched: 3,
            music: 1,
            searches: 1,
            channels: 1,
            playlists: 1,
            playlist_videos: 2,
            skipped: 2,
            approx_dates: 1,
            files: 3
        }
    );
}

#[test]
fn import_writes_history_apart_from_music_and_a_second_import_adds_nothing() {
    let t = TempDb::new("import");
    let st = store(&t);
    let z = stored_zip(&[
        (
            "a/Verlauf/Wiedergabeverlauf.html",
            html_file(&sample_entries()).into_bytes(),
            false,
        ),
        ("a/Abos.csv", SUBS.as_bytes().to_vec(), false),
        (
            "a/Meine Liste-Videos.csv",
            b"Video ID,Timestamp\nfffffffffff,2023-10-05T10:11:12+00:00\n".to_vec(),
            false,
        ),
    ]);
    let p = put(&t.dir, "t.zip", &z);
    let mut last = 0;
    let a = import(&st, &p, Parts::ALL, &AtomicBool::new(false), &mut |d| {
        last = d
    })
    .unwrap();
    assert_eq!(
        a,
        Added {
            watched: 3,
            music: 1,
            searches: 1,
            channels: 1,
            playlist_videos: 1
        }
    );
    assert_eq!(last, 7);
    assert_eq!(count(&st, "SELECT count(*) FROM history"), 3);
    assert_eq!(count(&st, "SELECT count(*) FROM music_watch"), 1);
    assert_eq!(
        count(
            &st,
            "SELECT count(*) FROM history WHERE title LIKE '%Song%' OR channel LIKE '%Topic%'"
        ),
        0
    );
    assert_eq!(
        count(
            &st,
            "SELECT count(*) FROM history WHERE title = 'Football highlights & goals'"
        ),
        1
    );
    assert_eq!(
        count(
            &st,
            "SELECT count(*) FROM search_history WHERE query = 'football tactics'"
        ),
        1
    );
    assert_eq!(
        count(
            &st,
            "SELECT count(*) FROM playlist p JOIN playlist_item i ON i.playlist_id = p.id WHERE p.title = 'Meine Liste'"
        ),
        1
    );
    // The entry with no readable date keeps its place: one second under the entry above it in the list.
    let times: Vec<i64> = st
        .read(|c| {
            let mut q = c.prepare("SELECT watched_at FROM history ORDER BY id")?;
            crate::data::collect(q.query_map([], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(
        Some(times[2] + 1000),
        date::localized("Nov 3, 2023, 8:00:00 AM IST"),
        "{times:?}"
    );
    let (mut watches, mut music, mut searches) = (0, 0, 0);
    st.taste_inputs(
        100,
        |w| {
            if w.music {
                music += 1
            } else {
                watches += 1
            }
            true
        },
        |_, _| searches += 1,
    )
    .unwrap();
    assert_eq!(
        (watches, music, searches),
        (3, 1, 1),
        "searches are counted once, not per table"
    );
    let b = import(&st, &p, Parts::ALL, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(b, Added::default());
    assert_eq!(count(&st, "SELECT count(*) FROM history"), 3);
    // Deleting an entry is respected by a later import.
    st.delete_history(None).unwrap();
    assert_eq!(count(&st, "SELECT count(*) FROM music_watch"), 0);
    let c = import(
        &st,
        &p,
        Parts {
            history: true,
            learn: true,
            searches: false,
            subscriptions: false,
            playlists: false,
        },
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(c.watched, 0, "deleted entries do not come back");
}

#[test]
fn with_learning_off_music_and_the_long_search_list_are_not_kept() {
    let t = TempDb::new("nolearn");
    let st = store(&t);
    let p = put(&t.dir, "h.html", html_file(&sample_entries()).as_bytes());
    let a = import(
        &st,
        &p,
        Parts {
            learn: false,
            ..Parts::ALL
        },
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((a.watched, a.music, a.searches), (3, 0, 1));
    assert_eq!(count(&st, "SELECT count(*) FROM music_watch"), 0);
    assert_eq!(count(&st, "SELECT count(*) FROM import_search"), 0);
    assert_eq!(count(&st, "SELECT count(*) FROM search_history"), 1);
}

#[test]
fn only_the_ticked_parts_are_written() {
    let t = TempDb::new("parts");
    let st = store(&t);
    let p = put(&t.dir, "h.html", html_file(&sample_entries()).as_bytes());
    let a = import(
        &st,
        &p,
        Parts {
            history: false,
            learn: true,
            searches: true,
            subscriptions: true,
            playlists: true,
        },
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!((a.watched, a.music, a.searches), (0, 0, 1));
    assert_eq!(count(&st, "SELECT count(*) FROM history"), 0);
}

#[test]
fn json_with_a_localized_prefix_and_ads() {
    let mut items = Vec::new();
    for i in 0..30 {
        items.push(format!(
            r#"{{"header":"YouTube","title":"Angesehen Titel {i}","titleUrl":"https://www.youtube.com/watch?v={}","subtitles":[{{"name":"Kanal","url":"https://www.youtube.com/channel/{CH}"}}],"time":"2023-11-05T16:53:{:02}.123Z","products":["YouTube"],"activityControls":["YouTube-Wiedergabeverlauf"]}}"#,
            vid(i),
            i
        ));
    }
    items.push(r#"{"header":"YouTube","title":"Angesehen Werbung","titleUrl":"https://www.youtube.com/watch?v=aaaaaaaaaaa","time":"2023-11-05T16:00:00Z","details":[{"name":"From Google Ads"}]}"#.into());
    items.push(r#"{"header":"YouTube","title":"Angesehen https://www.youtube.com/watch?v=zzzzzzzzzzz","titleUrl":"https://www.youtube.com/watch?v=zzzzzzzzzzz","time":"2023-11-05T15:00:00Z"}"#.into());
    items.push(r#"{"header":"YouTube Music","title":"Angesehen Lied","titleUrl":"https://music.youtube.com/watch?v=mmmmmmmmmmm","subtitles":[{"name":"Sänger - Topic"}],"time":"2023-11-05T14:00:00Z","products":["YouTube"]}"#.into());
    items.push(r#"{"header":"YouTube","title":"Gesucht nach hindi gaane","titleUrl":"https://www.youtube.com/results?search_query=hindi+gaane","time":"2023-11-05T13:00:00Z"}"#.into());
    let json = format!("[{}]", items.join(",\n"));
    let t = TempDb::new("json");
    let st = store(&t);
    let p = put(&t.dir, "x/Verlauf/Wiedergabeverlauf.json", json.as_bytes());
    let s = scan(
        p.parent().unwrap().parent().unwrap(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!((s.watched, s.music, s.searches, s.skipped), (30, 1, 1, 2));
    import(&st, &p, Parts::ALL, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(
        count(
            &st,
            "SELECT count(*) FROM history WHERE title = 'Titel 7' AND channel = 'Kanal'"
        ),
        1
    );
    assert_eq!(
        count(
            &st,
            "SELECT count(*) FROM search_history WHERE query = 'hindi gaane'"
        ),
        1
    );
}

#[test]
fn hindi_titles_keep_their_joiners_and_hidden_characters_go() {
    let h = html_watch(
        "aaaaaaaaaaa",
        "\u{202E}क्रिकेट\u{200D} मैच\u{200B}",
        "चैनल",
        "5 नव॰ 2023, 10:23:45 pm IST",
        "YouTube",
        false,
    );
    let Entry::Watch {
        title, channel, at, ..
    } = parse::html_entry(&h)
    else {
        panic!()
    };
    assert_eq!(title, "क्रिकेट\u{200D} मैच");
    assert_eq!(channel, "चैनल");
    assert!(at.is_some());
}

#[test]
fn a_folder_is_read_and_links_are_not_followed() {
    let t = TempDb::new("dir");
    let outside = TempDb::new("outside");
    put(
        &outside.dir,
        "secret/Verlauf.html",
        html_file(&sample_entries()).as_bytes(),
    );
    let root = t.dir.join("Takeout");
    put(&root, "YouTube/Abos/Abos.csv", SUBS.as_bytes());
    std::os::unix::fs::symlink(outside.dir.join("secret"), root.join("link")).unwrap();
    let s = scan(&root, &AtomicBool::new(false)).unwrap();
    assert_eq!((s.channels, s.watched, s.files), (1, 0, 1));
}

#[test]
fn files_with_nothing_for_mica_are_refused_in_plain_words() {
    let t = TempDb::new("none");
    let p = put(&t.dir, "x.html", b"<html><p>nothing</p></html>");
    let e = scan(&p, &AtomicBool::new(false)).unwrap_err();
    assert!(
        matches!(&e, StoreError::Import(m) if m.contains("Takeout")),
        "{e}"
    );
    let junk = put(
        &t.dir,
        "y.zip",
        b"PK\x03\x04 not really a zip at all, just junk bytes",
    );
    assert!(scan(&junk, &AtomicBool::new(false)).is_err());
}

#[test]
fn cancel_stops_and_keeps_what_was_written() {
    let t = TempDb::new("cancel");
    let st = store(&t);
    let entries: Vec<String> = (0..12_000)
        .map(|i| {
            html_watch(
                &vid(i),
                "T",
                "C",
                &format!("Nov 5, 2023, 10:{:02}:{:02} PM IST", (i / 60) % 60, i % 60),
                "YouTube",
                false,
            )
        })
        .collect();
    let p = put(&t.dir, "h.html", html_file(&entries).as_bytes());
    let cancel = AtomicBool::new(false);
    let r = import(&st, &p, Parts::ALL, &cancel, &mut |d| {
        if d >= 5000 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(matches!(&r, Err(e) if is_cancelled(e)));
    let n = count(&st, "SELECT count(*) FROM history");
    assert!((5000..12_000).contains(&n), "{n}");
    let a = import(&st, &p, Parts::ALL, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(
        a.watched as i64 + n,
        12_000,
        "carrying on adds only the rest"
    );
}

/// A raw DEFLATE stream: one literal, then `n` copies of 258 bytes (fixed codes).
fn bomb_stream(n: usize) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut put = |v: u32, len: u32, msb: bool| {
        for i in 0..len {
            let k = if msb { len - 1 - i } else { i };
            bits.push(v >> k & 1 == 1);
        }
    };
    put(1, 1, false);
    put(1, 2, false);
    put(0b10010001, 8, true); // literal 'a'
    for _ in 0..n {
        put(0b11000101, 8, true); // length 258
        put(0, 5, true); // distance 1
    }
    put(0, 7, true);
    bits.chunks(8)
        .map(|c| {
            c.iter()
                .enumerate()
                .fold(0u8, |b, (i, x)| b | (u8::from(*x) << i))
        })
        .collect()
}

#[test]
fn inflate_reads_back_what_was_put_in_and_a_bomb_is_stopped() {
    let raw = bomb_stream(1000);
    let mut out = Vec::new();
    inflate::Inflate::new(&raw[..])
        .read_to_end(&mut out)
        .unwrap();
    assert_eq!(out.len(), 1 + 258 * 1000);
    assert!(out.iter().all(|b| *b == b'a'));

    // The same stream in a zip whose entry claims its true size: the ratio gives it away.
    let raw = bomb_stream(200_000);
    let size = 1 + 258 * 200_000u64;
    let t = TempDb::new("bomb");
    let mut z = Vec::new();
    z.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    z.extend_from_slice(&(size as u32).to_le_bytes());
    z.extend_from_slice(&[5, 0, 0, 0]);
    z.extend_from_slice(b"a.csv");
    let off = 0u32;
    z.extend_from_slice(&raw);
    let cd = z.len() as u32;
    z.extend_from_slice(&[
        0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ]);
    z.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    z.extend_from_slice(&(size as u32).to_le_bytes());
    z.extend_from_slice(&[5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    z.extend_from_slice(&off.to_le_bytes());
    z.extend_from_slice(b"a.csv");
    let cd_len = z.len() as u32 - cd;
    z.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0, 1, 0, 1, 0]);
    z.extend_from_slice(&cd_len.to_le_bytes());
    z.extend_from_slice(&cd.to_le_bytes());
    z.extend_from_slice(&[0, 0]);
    let p = put(&t.dir, "bomb.zip", &z);
    let mut f = File::open(&p).unwrap();
    let es = zip::entries(&mut f, |_| true).unwrap();
    assert_eq!(es.len(), 1);
    let mut r = zip::open(&f, &es[0], 20).unwrap();
    let e = io::copy(&mut r, &mut io::sink()).unwrap_err();
    assert!(e.to_string().contains("bigger than it says"), "{e}");
}

#[test]
fn a_real_compressed_takeout_zip_is_read() {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/takeout/takeout_de.zip");
    let s = scan(&p, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        (
            s.watched,
            s.music,
            s.searches,
            s.channels,
            s.playlists,
            s.playlist_videos
        ),
        (600, 40, 30, 2, 1, 3)
    );
    assert_eq!(s.approx_dates, 5);
}

/// Hundreds of thousands of rows: run with `cargo test -p mica-store --release -- --ignored`.
#[test]
#[ignore]
fn two_hundred_thousand_rows_import_in_seconds() {
    let t = TempDb::new("big");
    let st = store(&t);
    let entries: Vec<String> = (0..200_000)
        .map(|i| {
            let d = 1 + (i / 20_000) % 28;
            html_watch(
                &vid(i),
                &format!("Video title number {i} about things"),
                &format!("Channel {}", i % 900),
                &format!(
                    "Nov {d}, 2023, 10:{:02}:{:02} PM IST",
                    (i / 60) % 60,
                    i % 60
                ),
                "YouTube",
                false,
            )
        })
        .collect();
    let body = html_file(&entries);
    let z = stored_zip(&[(
        "Takeout/YouTube/history/watch-history.html",
        body.into_bytes(),
        false,
    )]);
    let p = put(&t.dir, "big.zip", &z);
    let t0 = std::time::Instant::now();
    let s = scan(&p, &AtomicBool::new(false)).unwrap();
    let scan_t = t0.elapsed();
    let t1 = std::time::Instant::now();
    let a = import(&st, &p, Parts::ALL, &AtomicBool::new(false), &mut |_| {}).unwrap();
    eprintln!("scan {scan_t:?}, import {:?}", t1.elapsed());
    assert_eq!((s.watched, a.watched), (200_000, 200_000));
    let t2 = std::time::Instant::now();
    let again = import(&st, &p, Parts::ALL, &AtomicBool::new(false), &mut |_| {}).unwrap();
    eprintln!("second import {:?}", t2.elapsed());
    assert_eq!(again.watched, 0);
}

#[allow(dead_code)]
fn _unused(_: &mut dyn Write) {}
