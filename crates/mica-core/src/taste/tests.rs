use super::*;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;

/// A tiny deterministic counter standing in for a random number generator.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

fn pick<'a>(r: &mut Lcg, v: &[&'a str]) -> &'a str {
    v[r.next(v.len())]
}

/// A football fan who also watches cooking in Hindi.
fn fan() -> Taste {
    let mut r = Lcg(1);
    let mut b = Builder::new(NOW);
    let fb_ch = ["Goal TV", "Tactics Board", "Match Day"];
    let fb_a = ["Premier League", "Champions League", "La Liga", "World Cup"];
    let fb_b = [
        "highlights",
        "goals",
        "tactics explained",
        "transfer news",
        "best saves",
    ];
    let co_ch = ["रसोई घर", "देसी तड़का"];
    let co_a = ["पनीर बटर मसाला", "आलू गोभी", "छोले भटूरे", "दाल तड़का"];
    let co_b = ["रेसिपी", "बनाने की विधि", "आसान तरीका"];
    for i in 0..400 {
        let age = (i / 4) as i64; // 100 days
        let at = NOW - age * DAY - (i as i64 % 4) * 3_600_000;
        let id = format!("w{i:09}");
        match r.next(10) {
            0..=5 => b.watch(
                &id,
                pick(&mut r, &fb_ch),
                &format!("{} {} {}", pick(&mut r, &fb_a), pick(&mut r, &fb_b), i % 7),
                at,
                1.0,
            ),
            6..=8 => b.watch(
                &id,
                pick(&mut r, &co_ch),
                &format!("{} {}", pick(&mut r, &co_a), pick(&mut r, &co_b)),
                at,
                1.0,
            ),
            _ => b.watch(&id, "Random Guy", &format!("Thing number {i}"), at, 1.0),
        }
    }
    for q in [
        "premier league table",
        "paneer recipe",
        "champions league draw",
    ] {
        b.search(q, NOW - DAY);
    }
    b.finish()
}

fn cand(id: &str, channel: &str, title: &str) -> Cand {
    Cand {
        id: id.into(),
        title: title.into(),
        channel: channel.into(),
    }
}

#[test]
fn words_work_in_every_script_and_filler_is_dropped() {
    assert_eq!(
        tokens("The Best Football Goals 2024!"),
        ["", "best", "football", "goals", ""]
    );
    assert_eq!(
        tokens("पनीर बटर मसाला रेसिपी।"),
        ["पनीर", "बटर", "मसाला", "रेसिपी"]
    );
    assert_eq!(tokens("சமையல் குறிப்புகள்"), ["சமையல்", "குறிப்புகள்"]);
    assert_eq!(tokens("東京の天気"), ["東京", "京の", "の天", "天気"]);
    assert_eq!(tokens("क्रिकेट\u{200D} मैच"), ["क्रिकेट", "मैच"]);
}

#[test]
fn the_fan_s_profile_is_small_and_finds_both_loves() {
    let t = fan();
    assert!(t.is_usable());
    assert!(t.to_json().len() < 200 * 1024, "{}", t.to_json().len());
    let top: Vec<&str> = t.channels.iter().take(5).map(|c| c.key.as_str()).collect();
    assert!(
        top.contains(&"goal tv") && top.contains(&"रसोई घर"),
        "{top:?}"
    );
    let back = Taste::from_json(&t.to_json()).unwrap();
    assert_eq!(
        (back.n, back.channels.len(), back.words.len(), &back.recent),
        (t.n, t.channels.len(), t.words.len(), &t.recent)
    );
}

#[test]
fn ranking_puts_taste_first_and_keeps_variety() {
    let t = fan();
    let s = Scorer::new(&t);
    let mut c: Vec<Cand> = vec![];
    for i in 0..8 {
        c.push(cand(
            &format!("g{i}"),
            "Goal TV",
            &format!("Premier League highlights {i}"),
        ));
    }
    c.push(cand(
        "n1",
        "Pitch Side",
        "Champions League goals of the week",
    ));
    c.push(cand("k1", "रसोई घर", "छोले भटूरे आसान तरीका"));
    c.push(cand("p1", "Daily Politics", "Election results live"));
    c.push(cand("p2", "Cartoon Club", "Funny cartoons for kids"));
    c.push(cand(
        "seen",
        "Goal TV",
        "Premier League highlights just watched",
    ));
    let mut t2 = t.clone();
    t2.recent.insert(0, "seen".into());
    let s2 = Scorer::new(&t2);
    assert!(rank(&c, &s).len() == c.len());
    let order = rank(&c, &s2);
    let ids: Vec<&str> = order.iter().map(|i| c[*i].id.as_str()).collect();
    assert!(
        !ids.contains(&"seen"),
        "just watched is never offered again"
    );
    let first6: Vec<&str> = ids.iter().take(6).copied().collect();
    let goal_tv = first6.iter().filter(|i| i.starts_with('g')).count();
    assert!(
        goal_tv <= 3,
        "one channel does not fill the row: {first6:?}"
    );
    assert!(
        first6.contains(&"k1"),
        "the Hindi cooking video is up there: {first6:?}"
    );
    assert!(
        !ids[..4].contains(&"p1") && !ids[..4].contains(&"p2"),
        "{ids:?}"
    );
    // A place in five is left for a channel not watched before.
    let place5 = ids[4];
    assert!(["n1", "p1", "p2"].contains(&place5), "{ids:?}");
}

#[test]
fn extra_rows_and_categories_use_only_the_persons_own_words() {
    let t = fan();
    let vocab: HashSet<String> = t.words.iter().map(|w| w.t.clone()).collect();
    let rows = interests(&t, &[]);
    assert!(rows.len() >= 3 && rows.len() <= 4, "{rows:?}");
    for r in &rows {
        match r {
            Interest::Because { video, .. } => assert!(video.starts_with('w')),
            Interest::About { query } => {
                for w in tokens(query) {
                    assert!(vocab.contains(&w), "{query}: {w}");
                }
            }
        }
    }
    let p = propose(&t, &["Gaming".into()], &["Premier League".into()]);
    assert!(!p.is_empty() && p.len() <= 6, "{p:?}");
    assert!(
        p.iter()
            .all(|c| !c.to_lowercase().contains("premier league")),
        "never shown: {p:?}"
    );
    assert!(
        p.iter()
            .any(|c| c.chars().any(|ch| ('\u{0900}'..='\u{097F}').contains(&ch))),
        "a Hindi topic: {p:?}"
    );
    assert!(
        p.iter().all(|c| !c.to_lowercase().contains("goal")),
        "channel words are not topics: {p:?}"
    );
}

#[test]
fn a_child_gets_child_things_and_nothing_from_outside_their_own_words() {
    let mut r = Lcg(5);
    let mut b = Builder::new(NOW);
    let ch = ["Peppa Fun", "ABC Learn"];
    let a = [
        "counting numbers",
        "alphabet phonics",
        "animal sounds",
        "colours song",
    ];
    for i in 0..120 {
        b.watch(
            &format!("k{i:09}"),
            pick(&mut r, &ch),
            &format!("{} for kids {}", pick(&mut r, &a), i % 5),
            NOW - (i as i64 / 3) * DAY,
            1.0,
        );
    }
    let t = b.finish();
    let s = Scorer::new(&t);
    let c = vec![
        cand("x1", "Late Night Show", "Roast of a celebrity, adults only"),
        cand("x2", "Crime Docs", "True crime: the full case"),
        cand("y1", "ABC Learn", "counting numbers for kids 9"),
        cand("y2", "New Kids Channel", "alphabet phonics for kids"),
    ];
    let order = rank(&c, &s);
    assert_eq!(c[order[0]].id, "y1");
    assert!(c[order[1]].id == "y2", "{order:?}");
    let vocab: HashSet<String> = t.words.iter().map(|w| w.t.clone()).collect();
    for q in propose(&t, &[], &[])
        .iter()
        .chain(interests(&t, &[]).iter().filter_map(|i| match i {
            Interest::About { query } => Some(query),
            _ => None,
        }))
    {
        for w in tokens(q) {
            assert!(vocab.contains(&w), "{q}");
        }
    }
}

#[test]
fn too_little_history_gives_nothing() {
    let mut b = Builder::new(NOW);
    for i in 0..5 {
        b.watch(&format!("v{i}"), "A", "some title here", NOW - DAY, 1.0);
    }
    let t = b.finish();
    assert!(!t.is_usable() && interests(&t, &[]).is_empty() && propose(&t, &[], &[]).is_empty());
}

#[test]
fn recent_watching_counts_more_and_watching_updates_the_profile() {
    let mut b = Builder::new(NOW);
    for i in 0..30 {
        b.watch(
            &format!("o{i}"),
            "Old Channel",
            "ancient history documentary",
            NOW - 400 * DAY,
            1.0,
        );
        b.watch(
            &format!("n{i}"),
            "New Channel",
            "modern robotics lecture",
            NOW - 2 * DAY,
            1.0,
        );
    }
    let mut t = b.finish();
    assert_eq!(t.channels[0].key, "new channel");
    for i in 0..60 {
        t.add_watch(
            &format!("a{i}"),
            "Old Channel",
            "ancient history documentary",
            NOW + i * 1000,
            1.0,
        );
    }
    assert_eq!(
        t.channels[0].key, "old channel",
        "a burst of watching moves the profile at once"
    );
    assert_eq!(t.recent[0], "a59");
}

#[test]
fn music_and_early_exits_count_less() {
    assert!(watch_weight(0.0, None, true) < watch_weight(0.0, None, false));
    assert!(watch_weight(10.0, Some(600.0), false) < 1.0);
    assert!(watch_weight(590.0, Some(600.0), false) > 1.0);
    assert_eq!(
        watch_weight(0.0, Some(600.0), false),
        1.0,
        "unknown is neutral"
    );
}

/// 200,000 videos: run with `cargo test -p mica-core --release -- --ignored --nocapture`.
#[test]
#[ignore]
fn someone_with_200000_videos() {
    let mut r = Lcg(9);
    let words: Vec<String> = (0..20_000).map(|i| format!("word{i}")).collect();
    let t0 = std::time::Instant::now();
    let mut b = Builder::new(NOW);
    for i in 0..200_000usize {
        let title = format!(
            "{} {} {} {} {}",
            words[r.next(20_000)],
            words[r.next(300)],
            words[r.next(20_000)],
            words[r.next(50)],
            i
        );
        b.watch(
            &format!("v{i:010}"),
            &format!("Channel {}", r.next(2000)),
            &title,
            NOW - (i as i64 / 300) * DAY,
            1.0,
        );
    }
    let t = b.finish();
    let built = t0.elapsed();
    let json = t.to_json();
    let s = Scorer::new(&t);
    let t1 = std::time::Instant::now();
    let c: Vec<Cand> = (0..300)
        .map(|i| {
            cand(
                &format!("c{i}"),
                &format!("Channel {}", i % 40),
                &format!("{} {}", words[i], words[i + 1]),
            )
        })
        .collect();
    let o = rank(&c, &s);
    eprintln!(
        "built {built:?}, json {} KB, rank 300 {:?}, ranked {}",
        json.len() / 1024,
        t1.elapsed(),
        o.len()
    );
    assert!(json.len() < 512 * 1024);
}
