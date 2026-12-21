//! The command bar's pure parts: what it can run, fuzzy matching, ranking with how often
//! and how recently each pick was made, sections, actions and the recents store.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use mica_core::commands::{COMMANDS, Keymap, UiState};
use mica_core::spec::SPECS;
use mica_store::{ChannelRow, VideoRow};
use serde::{Deserialize, Serialize};

pub const RECENTS_MAX: usize = 8;
const FREQ_MAX: usize = 300;
/// Setting key that keeps the recents and the pick counts.
pub const STATE_KEY: &str = "palette_state";

/// Commands offered when the query is empty.
const SUGGESTED: [&str; 5] = [
    "go.home",
    "edit.search",
    "view.theme",
    "view.customize",
    "app.settings",
];

/// Explore destinations that have no command of their own.
const GO_EXTRA: [&str; 4] = ["Trending", "Music", "Gaming", "News"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Command(String),
    Go(String),
    Setting(String),
    /// "Change shortcut for X": the command id.
    Shortcut(String),
    /// A theme preset id (`mica_core::themes`).
    Theme(String),
    Video(Box<VideoRow>),
    Channel(Box<ChannelRow>),
    Playlist(String),
    /// "Add Football to Home": the name as it will be stored.
    AddCategory(String),
    /// "Search YouTube for football": the words as typed.
    Search(String),
}

/// Display order of the sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Section {
    Recent,
    Suggested,
    TopHit,
    Commands,
    GoTo,
    Settings,
    Themes,
    Shortcuts,
    Library,
    Videos,
    Channels,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Recent => "Recent",
            Section::Suggested => "Suggested",
            Section::TopHit => "Top hit",
            Section::Commands => "Commands",
            Section::GoTo => "Go to",
            Section::Settings => "Settings",
            Section::Themes => "Looks",
            Section::Shortcuts => "Shortcuts",
            Section::Library => "Your library",
            Section::Videos => "Videos",
            Section::Channels => "Channels from YouTube",
        }
    }

    fn cap(self) -> usize {
        match self {
            Section::Commands | Section::Settings | Section::Library => 4,
            Section::GoTo | Section::Themes => 3,
            Section::Shortcuts => 2,
            Section::Videos | Section::Channels => 5,
            _ => RECENTS_MAX,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub kind: Kind,
    pub section: Section,
    pub title: String,
    pub subtitle: String,
    /// The shortcut keys, or "Setting", "Video", "Channel".
    pub hint: String,
    /// More words that match, lower case.
    pub extra: String,
    /// Three colours for a theme's swatch.
    pub swatch: Option<[u32; 3]>,
    #[serde(skip)]
    tc: Vec<char>,
}

impl Item {
    pub fn new(
        kind: Kind,
        section: Section,
        title: String,
        subtitle: String,
        hint: String,
    ) -> Self {
        let mut i = Item {
            kind,
            section,
            title,
            subtitle,
            hint,
            extra: String::new(),
            swatch: None,
            tc: Vec::new(),
        };
        i.fix();
        i
    }

    fn with_extra(mut self, extra: String) -> Self {
        self.extra = extra.to_lowercase();
        self
    }

    /// Rebuild what is not stored (after reading from disk).
    pub fn fix(&mut self) {
        self.tc = lower(&self.title);
    }

    pub fn key(&self) -> String {
        match &self.kind {
            Kind::Command(i) => format!("cmd:{i}"),
            Kind::Go(n) => format!("go:{n}"),
            Kind::Setting(i) => format!("set:{i}"),
            Kind::Shortcut(i) => format!("key:{i}"),
            Kind::Theme(i) => format!("theme:{i}"),
            Kind::Video(v) => format!("vid:{}", v.id),
            Kind::Channel(c) => format!("ch:{}", c.id),
            Kind::Playlist(i) => format!("pl:{i}"),
            Kind::AddCategory(n) => format!("cat:{n}"),
            Kind::Search(_) => "search".into(),
        }
    }
}

fn lower(s: &str) -> Vec<char> {
    s.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

/// "Add Football to Home" for what is typed, unless Home has it already or the name is
/// unusable.
pub fn add_category_item(query: &str, have: &[String]) -> Option<Item> {
    let name = mica_core::categories::clean(query)?;
    if have.iter().any(|h| h.eq_ignore_ascii_case(&name)) {
        return None;
    }
    Some(Item::new(
        Kind::AddCategory(name.clone()),
        Section::Commands,
        format!("Add {name} to Home"),
        "Category".into(),
        "Home".into(),
    ))
}

/// The typed words always come first as a YouTube search, so Return searches; adding a
/// category is last and never the preselected row.
pub fn search_first(mut rows: Vec<Row>, query: &str, add: Option<Item>) -> Vec<Row> {
    let words = query.trim();
    if words.is_empty() {
        return rows;
    }
    let search = Item::new(
        Kind::Search(words.to_owned()),
        Section::Videos,
        format!("Search YouTube for {words}"),
        "All results".into(),
        "Search".into(),
    );
    rows.insert(0, item_row(&search, Section::Videos, vec![]));
    if let Some(add) = add {
        rows.push(Row::Header(Section::Commands));
        rows.push(item_row(&add, Section::Commands, vec![]));
    }
    rows
}

/// Commands and destinations: they follow the keymap and the screen, so they are rebuilt
/// each time the bar opens. Settings, shortcuts and themes are built once
/// (`static_items`).
pub fn dynamic_items(
    state: &UiState,
    keymap: &Keymap,
    implemented: impl Fn(&str) -> bool,
) -> Vec<Item> {
    let mut v = Vec::new();
    for c in COMMANDS {
        if c.id == "view.command_bar" || !implemented(c.id) || !(c.available)(state) {
            continue;
        }
        let hint = keymap
            .keys(c)
            .first()
            .map(|k| crate::settings::pretty_keys(k))
            .unwrap_or_default();
        let go = crate::menus::destination(c.id).is_some();
        let title = if c.id == "view.theme" {
            "Looks and colours…".to_owned()
        } else {
            c.title.to_owned()
        };
        let section = if go { Section::GoTo } else { Section::Commands };
        let sub = if go { "Go to" } else { "Command" };
        v.push(Item::new(
            Kind::Command(c.id.into()),
            section,
            title,
            sub.into(),
            hint,
        ));
    }
    for g in GO_EXTRA {
        v.push(Item::new(
            Kind::Go(g.into()),
            Section::GoTo,
            g.into(),
            "Explore".into(),
            String::new(),
        ));
    }
    v
}

pub fn static_items(implemented: impl Fn(&str) -> bool) -> Vec<Item> {
    let mut v = Vec::new();
    for s in SPECS {
        v.push(
            Item::new(
                Kind::Setting(s.id.into()),
                Section::Settings,
                s.title.into(),
                s.pane.title().into(),
                "Setting".into(),
            )
            .with_extra(format!("{} {}", s.description, s.keywords.join(" "))),
        );
    }
    for c in COMMANDS {
        if c.id != "view.command_bar" && implemented(c.id) {
            v.push(
                Item::new(
                    Kind::Shortcut(c.id.into()),
                    Section::Shortcuts,
                    format!("Change shortcut for {}", c.title),
                    "Shortcuts".into(),
                    "Shortcut".into(),
                )
                .with_extra("keys binding".into()),
            );
        }
    }
    for b in mica_core::looks::builtins() {
        let mut it = Item::new(
            Kind::Theme(b.id.clone()),
            Section::Themes,
            b.name.clone(),
            mica_core::looks::style_name(b.style).to_owned(),
            "Look".into(),
        )
        .with_extra(format!("look theme background {}", b.description));
        if let mica_core::looks::Kind::Theme(t) = b.kind {
            it.swatch = Some([t.bg, t.acc, t.ink]);
        }
        v.push(it);
    }
    for f in mica_core::themestore::embedded() {
        let mut it = Item::new(
            Kind::Theme(format!("{}{}", mica_core::themestore::PRESET_PREFIX, f.id)),
            Section::Themes,
            f.name.clone(),
            "Look".into(),
            "Look".into(),
        )
        .with_extra("look theme background".into());
        it.swatch = Some([f.dark.bg, f.accent_colours().0, f.dark.ink]);
        v.push(it);
    }
    v
}

// ---- Fuzzy matching ----

fn is_word_start(t: &[char], i: usize) -> bool {
    i == 0 || !t[i - 1].is_alphanumeric()
}

/// How well `w` matches title `t` (both lower case), with the title positions to
/// highlight: prefix 100, a word's start 85, initials 75, inside a word 65, scattered
/// letters 40.
fn word_match(w: &[char], t: &[char]) -> Option<(u32, Vec<usize>)> {
    if w.is_empty() || w.len() > t.len() {
        return None;
    }
    let range = |i: usize| (i..i + w.len()).collect::<Vec<_>>();
    if t.starts_with(w) {
        return Some((100, range(0)));
    }
    let at = |i: usize| t[i..].starts_with(w);
    if let Some(i) = (1..=t.len() - w.len()).find(|&i| is_word_start(t, i) && at(i)) {
        return Some((85, range(i)));
    }
    let initials: Vec<usize> = (0..t.len())
        .filter(|&i| is_word_start(t, i) && t[i].is_alphanumeric())
        .collect();
    if w.len() > 1 && initials.len() >= w.len() {
        for s in 0..=initials.len() - w.len() {
            if (0..w.len()).all(|k| t[initials[s + k]] == w[k]) {
                return Some((75, initials[s..s + w.len()].to_vec()));
            }
        }
    }
    if let Some(i) = (0..=t.len() - w.len()).find(|&i| at(i)) {
        return Some((65, range(i)));
    }
    let mut pos = Vec::with_capacity(w.len());
    let mut from = 0;
    for &c in w {
        let i = (from..t.len()).find(|&i| t[i] == c)?;
        pos.push(i);
        from = i + 1;
    }
    Some((40, pos))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub score: u32,
    /// Title positions (in characters) to highlight.
    pub marks: Vec<usize>,
}

/// Every word of the query must match: in the title (best), or in the subtitle, hint or
/// extra words (20). Words are lower case.
pub fn item_match(it: &Item, words: &[Vec<char>]) -> Option<Match> {
    let mut total = 0;
    let mut marks = Vec::new();
    for w in words {
        if let Some((s, m)) = word_match(w, &it.tc) {
            total += s;
            marks.extend(m);
        } else {
            let ws: String = w.iter().collect();
            let rest = it.extra.contains(&ws)
                || it.subtitle.to_lowercase().contains(&ws)
                || it.hint.to_lowercase().contains(&ws);
            if !rest {
                return None;
            }
            total += 20;
        }
    }
    marks.sort_unstable();
    marks.dedup();
    Some(Match {
        score: total / words.len().max(1) as u32,
        marks,
    })
}

pub fn query_words(q: &str) -> Vec<Vec<char>> {
    q.split_whitespace().map(lower).collect()
}

// ---- Recents and how often / recently things are picked ----

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub recents: Vec<Item>,
    /// Item key to (times picked, last pick in ms).
    pub freq: HashMap<String, (u32, i64)>,
}

impl Saved {
    pub fn from_json(s: &str) -> Saved {
        let mut v: Saved = serde_json::from_str(s).unwrap_or_default();
        v.recents.truncate(RECENTS_MAX);
        for r in &mut v.recents {
            r.fix();
        }
        v
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Newest first, no repeats, the last 8.
    pub fn picked(&mut self, item: &Item, now_ms: i64) {
        let key = item.key();
        self.recents.retain(|r| r.key() != key);
        let mut r = item.clone();
        r.section = Section::Recent;
        self.recents.insert(0, r);
        self.recents.truncate(RECENTS_MAX);
        let e = self.freq.entry(key).or_insert((0, now_ms));
        *e = (e.0 + 1, now_ms);
        if self.freq.len() > FREQ_MAX
            && let Some(old) = self
                .freq
                .iter()
                .min_by_key(|(_, v)| v.1)
                .map(|(k, _)| k.clone())
        {
            self.freq.remove(&old);
        }
    }

    /// Up to 45 points: how often (to 10 picks) and how lately.
    pub fn bonus(&self, key: &str, now_ms: i64) -> u32 {
        let Some(&(n, last)) = self.freq.get(key) else {
            return 0;
        };
        let age_h = (now_ms - last).max(0) / 3_600_000;
        let recent = match age_h {
            0..=1 => 25,
            2..=24 => 18,
            25..=168 => 8,
            _ => 0,
        };
        n.min(10) * 2 + recent
    }
}

// ---- Sections ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnlineState {
    #[default]
    Idle,
    Loading,
    Done,
    Offline,
}

#[derive(Debug, Clone, Default)]
pub struct Online {
    pub videos: Vec<Item>,
    pub channels: Vec<Item>,
    pub state: OnlineState,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Header(Section),
    Item { item: Box<Item>, marks: Vec<usize> },
    Skeleton,
    Note(&'static str),
}

fn item_row(it: &Item, section: Section, marks: Vec<usize>) -> Row {
    let mut it = it.clone();
    it.section = section;
    Row::Item {
        item: Box::new(it),
        marks,
    }
}

/// What the list shows for `query`. `sources` are the local lists (commands, settings,
/// themes, library). The top hit is the best local match, so online results arriving later
/// never change the highlighted row.
pub fn build(
    sources: &[&[Item]],
    online: &Online,
    query: &str,
    saved: &Saved,
    now_ms: i64,
) -> Vec<Row> {
    let words = query_words(query);
    let mut rows = Vec::new();
    if words.is_empty() {
        if !saved.recents.is_empty() {
            rows.push(Row::Header(Section::Recent));
            rows.extend(
                saved
                    .recents
                    .iter()
                    .map(|r| item_row(r, Section::Recent, vec![])),
            );
        }
        let all = || sources.iter().flat_map(|s| s.iter());
        let sug: Vec<_> = SUGGESTED
            .iter()
            .filter_map(|id| all().find(|i| i.kind == Kind::Command((*id).into())))
            .collect();
        if !sug.is_empty() {
            rows.push(Row::Header(Section::Suggested));
            rows.extend(
                sug.into_iter()
                    .map(|i| item_row(i, Section::Suggested, vec![])),
            );
        }
        return rows;
    }
    let mut hits: Vec<(u32, &Item, Match)> = Vec::new();
    for it in sources.iter().flat_map(|s| s.iter()) {
        if let Some(m) = item_match(it, &words) {
            hits.push((m.score + saved.bonus(&it.key(), now_ms), it, m));
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    let mut top = None;
    if let Some(h) = hits.first() {
        top = Some(h.1.key());
        rows.push(Row::Header(Section::TopHit));
        rows.push(item_row(h.1, Section::TopHit, h.2.marks.clone()));
    } else {
        // Nothing local matches: the best online result with the query in its title.
        let best = online
            .videos
            .iter()
            .chain(&online.channels)
            .filter_map(|it| item_match(it, &words).map(|m| (m.score, it, m)))
            .max_by_key(|h| h.0);
        if let Some((_, it, m)) = best {
            top = Some(it.key());
            rows.push(Row::Header(Section::TopHit));
            rows.push(item_row(it, Section::TopHit, m.marks));
        }
    }
    for section in [
        Section::Commands,
        Section::GoTo,
        Section::Settings,
        Section::Themes,
        Section::Shortcuts,
        Section::Library,
    ] {
        let mine: Vec<_> = hits
            .iter()
            .filter(|h| h.1.section == section && Some(h.1.key()) != top)
            .take(section.cap())
            .collect();
        if !mine.is_empty() {
            rows.push(Row::Header(section));
            rows.extend(
                mine.into_iter()
                    .map(|h| item_row(h.1, section, h.2.marks.clone())),
            );
        }
    }
    if query.trim().chars().count() >= 2 {
        for (section, list) in [
            (Section::Videos, &online.videos),
            (Section::Channels, &online.channels),
        ] {
            let list: Vec<_> = list
                .iter()
                .filter(|i| Some(i.key()) != top)
                .take(section.cap())
                .collect();
            if !list.is_empty() {
                rows.push(Row::Header(section));
                for it in list {
                    let marks = item_match(it, &words).map(|m| m.marks).unwrap_or_default();
                    rows.push(item_row(it, section, marks));
                }
            } else if online.state == OnlineState::Loading {
                rows.push(Row::Header(section));
                rows.push(Row::Skeleton);
            }
        }
        if online.state == OnlineState::Offline {
            rows.push(Row::Note("Offline. Videos and channels need a connection."));
        }
    }
    rows
}

/// Row indexes that can be selected.
pub fn selectable(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| matches!(r, Row::Item { .. }))
        .map(|(i, _)| i)
        .collect()
}

// ---- Online results: only the latest query counts ----

pub fn next_seq(cell: &AtomicU64) -> u64 {
    cell.fetch_add(1, Ordering::AcqRel) + 1
}

pub fn is_latest(cell: &AtomicU64, seq: u64) -> bool {
    cell.load(Ordering::Acquire) == seq
}

// ---- Actions ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    WatchLater,
    CopyLink,
    OpenInBrowser,
    Subscribe,
    Unsubscribe,
}

impl Action {
    pub fn title(self, kind: &Kind) -> &'static str {
        match self {
            Action::Open => primary_label(kind),
            Action::WatchLater => "Watch later",
            Action::CopyLink => "Copy link",
            Action::OpenInBrowser => "Open in browser",
            Action::Subscribe => "Subscribe",
            Action::Unsubscribe => "Unsubscribe",
        }
    }

    pub fn keys(self) -> &'static str {
        match self {
            Action::Open => "↵",
            Action::WatchLater | Action::Subscribe | Action::Unsubscribe => "⌘↵",
            Action::CopyLink => "⇧⌘C",
            Action::OpenInBrowser => "⇧⌘O",
        }
    }
}

pub fn primary_label(kind: &Kind) -> &'static str {
    match kind {
        Kind::Command(_) => "Run Command",
        Kind::Go(_) => "Go",
        Kind::Setting(_) => "Open Setting",
        Kind::Shortcut(_) => "Change Shortcut",
        Kind::Theme(_) => "Apply Look",
        Kind::Video(_) => "Open Video",
        Kind::Channel(_) => "Open Channel",
        Kind::Playlist(_) => "Open Playlist",
        Kind::AddCategory(_) => "Add to Home",
        Kind::Search(_) => "Search",
    }
}

pub fn actions_for(kind: &Kind, subscribed: bool) -> Vec<Action> {
    match kind {
        Kind::Video(_) => vec![
            Action::Open,
            Action::WatchLater,
            Action::CopyLink,
            Action::OpenInBrowser,
        ],
        Kind::Channel(_) => vec![
            Action::Open,
            if subscribed {
                Action::Unsubscribe
            } else {
                Action::Subscribe
            },
            Action::CopyLink,
            Action::OpenInBrowser,
        ],
        _ => vec![Action::Open],
    }
}

/// The key combination as the bar writes it: `⇧⌘C`, `⌘↵`. `key` is the unmodified key.
pub fn chord(ctrl: bool, alt: bool, shift: bool, cmd: bool, key: &str) -> String {
    let mut s = String::new();
    for (on, g) in [(ctrl, "⌃"), (alt, "⌥"), (shift, "⇧"), (cmd, "⌘")] {
        if on {
            s.push_str(g);
        }
    }
    match key {
        "\r" | "\n" | "\u{3}" => s.push('↵'),
        k => s.push_str(&k.to_uppercase()),
    }
    s
}

/// Keys as chips: each modifier alone, then the rest (`⌘⇧N` gives `⌘`, `⇧`, `N`). Empty
/// for a hint that is not keys.
pub fn key_chips(hint: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = String::new();
    for c in hint.chars() {
        if rest.is_empty() && "⌘⇧⌥⌃".contains(c) {
            out.push(c.to_string());
        } else {
            rest.push(c);
        }
    }
    if !out.is_empty() && !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// The highlighted row after moving by `d`, wrapping at both ends.
pub fn moved(selected: usize, d: isize, rows: usize) -> usize {
    (selected as isize + d).rem_euclid(rows.max(1) as isize) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds() -> Vec<Item> {
        dynamic_items(
            &UiState::default(),
            &Keymap::default(),
            crate::menus::is_implemented,
        )
    }
    fn stat() -> Vec<Item> {
        static_items(crate::menus::is_implemented)
    }
    fn video(id: &str, title: &str, section: Section) -> Item {
        let v = VideoRow {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        };
        Item::new(
            Kind::Video(Box::new(v)),
            section,
            title.into(),
            "Lofi Girl".into(),
            "Video".into(),
        )
    }
    fn lib() -> Vec<Item> {
        vec![video(
            "dQw4w9WgXcQ",
            "Lofi beats to study to",
            Section::Library,
        )]
    }
    fn titles(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Item { item, .. } => Some(item.title.clone()),
                _ => None,
            })
            .collect()
    }
    fn headers(rows: &[Row]) -> Vec<Section> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Header(s) => Some(*s),
                _ => None,
            })
            .collect()
    }
    fn run(q: &str, online: &Online, saved: &Saved) -> Vec<Row> {
        let (c, s, l) = (cmds(), stat(), lib());
        build(&[&c, &s, &l], online, q, saved, 0)
    }

    #[test]
    fn fuzzy_finds_prefixes_initials_and_scattered_letters() {
        let t = lower("watch later");
        assert_eq!(word_match(&lower("watch"), &t).map(|m| m.0), Some(100));
        assert_eq!(word_match(&lower("wl"), &t), Some((75, vec![0, 6])));
        assert_eq!(word_match(&lower("later"), &t).map(|m| m.0), Some(85));
        assert_eq!(word_match(&lower("wtlr"), &t).map(|m| m.0), Some(40));
        assert_eq!(word_match(&lower("zz"), &t), None);
    }

    #[test]
    fn top_hit_comes_first_and_sections_keep_their_order() {
        let rows = run("history", &Online::default(), &Saved::default());
        let order = headers(&rows);
        assert_eq!(order[0], Section::TopHit);
        assert!(order.windows(2).all(|w| w[0] <= w[1]), "{order:?}");
        let t = titles(&rows);
        assert_eq!(t.iter().filter(|x| *x == "History").count(), 1, "{t:?}");
    }

    #[test]
    fn library_and_online_sections_follow_local_ones() {
        let online = Online {
            videos: vec![video("aaaaaaaaaaa", "lofi hip hop radio", Section::Videos)],
            channels: vec![],
            state: OnlineState::Loading,
        };
        let rows = run("lofi", &online, &Saved::default());
        let h = headers(&rows);
        assert_eq!(h[0], Section::TopHit);
        assert_eq!(titles(&rows)[0], "Lofi beats to study to");
        assert!(h.ends_with(&[Section::Videos, Section::Channels]), "{h:?}");
        assert!(rows.contains(&Row::Skeleton));
        let off = Online {
            state: OnlineState::Offline,
            ..Default::default()
        };
        assert!(
            run("lofi", &off, &Saved::default())
                .iter()
                .any(|r| matches!(r, Row::Note(_)))
        );
    }

    #[test]
    fn online_arrival_does_not_change_the_top_hit() {
        let before = run("lofi", &Online::default(), &Saved::default());
        let online = Online {
            videos: vec![video("bbbbbbbbbbb", "lofi lofi lofi", Section::Videos)],
            ..Default::default()
        };
        let after = run("lofi", &online, &Saved::default());
        assert_eq!(titles(&before)[0], titles(&after)[0]);
    }

    #[test]
    fn what_you_pick_often_ranks_higher() {
        let go = |t: &str| {
            Item::new(
                Kind::Go(t.into()),
                Section::GoTo,
                t.into(),
                String::new(),
                String::new(),
            )
        };
        let (a, b) = (go("set one"), go("reset two"));
        let top = |saved: &Saved| {
            let rows = build(
                &[&[a.clone(), b.clone()]],
                &Online::default(),
                "set",
                saved,
                1000,
            );
            titles(&rows)[0].clone()
        };
        let mut saved = Saved::default();
        assert_eq!(top(&saved), "set one");
        for _ in 0..8 {
            saved.picked(&b, 1000);
        }
        assert_eq!(top(&saved), "reset two");
        assert_eq!(saved.bonus("nothing", 1000), 0);
    }

    #[test]
    fn return_searches_youtube_and_never_adds_a_category() {
        let add = add_category_item("football", &[]);
        assert!(add.is_some());
        let rows = search_first(
            run("football", &Online::default(), &Saved::default()),
            " football ",
            add,
        );
        let sel = selectable(&rows);
        let kind = |i: usize| match &rows[i] {
            Row::Item { item, .. } => item.kind.clone(),
            r => panic!("not a row to pick: {r:?}"),
        };
        assert_eq!(kind(sel[0]), Kind::Search("football".into()));
        assert_eq!(
            kind(*sel.last().unwrap()),
            Kind::AddCategory("football".into())
        );
        assert!(search_first(vec![], "  ", None).is_empty());
    }

    #[test]
    fn recents_keep_the_last_eight_newest_first_without_repeats() {
        let mut s = Saved::default();
        let items: Vec<Item> = (0..10)
            .map(|i| {
                Item::new(
                    Kind::Go(format!("g{i}")),
                    Section::GoTo,
                    format!("g{i}"),
                    String::new(),
                    String::new(),
                )
            })
            .collect();
        for (n, it) in items.iter().enumerate() {
            s.picked(it, n as i64);
        }
        s.picked(&items[5], 99);
        assert_eq!(s.recents.len(), RECENTS_MAX);
        assert_eq!(s.recents[0].title, "g5");
        assert_eq!(s.recents.iter().filter(|r| r.title == "g5").count(), 1);
        let back = Saved::from_json(&s.to_json());
        assert_eq!(back.recents, s.recents);
        assert_eq!(back.freq, s.freq);
        assert_eq!(Saved::from_json("not json"), Saved::default());
    }

    #[test]
    fn empty_query_shows_recents_then_suggested_commands() {
        let mut s = Saved::default();
        let it = Item::new(
            Kind::Go("Music".into()),
            Section::GoTo,
            "Music".into(),
            String::new(),
            String::new(),
        );
        s.picked(&it, 1);
        let rows = run("", &Online::default(), &s);
        assert_eq!(headers(&rows), vec![Section::Recent, Section::Suggested]);
        assert_eq!(titles(&rows)[0], "Music");
    }

    #[test]
    fn only_the_latest_query_is_accepted() {
        let c = AtomicU64::new(0);
        let a = next_seq(&c);
        let b = next_seq(&c);
        assert!(!is_latest(&c, a));
        assert!(is_latest(&c, b));
    }

    #[test]
    fn actions_follow_the_kind() {
        let v = Kind::Video(Box::default());
        assert_eq!(
            actions_for(&v, false),
            vec![
                Action::Open,
                Action::WatchLater,
                Action::CopyLink,
                Action::OpenInBrowser
            ]
        );
        let ch = Kind::Channel(Box::new(ChannelRow {
            id: "x".into(),
            title: "t".into(),
            handle: None,
            avatar_url: None,
        }));
        assert_eq!(actions_for(&ch, true)[1], Action::Unsubscribe);
        assert_eq!(
            actions_for(&Kind::Go("x".into()), false),
            vec![Action::Open]
        );
        assert_eq!(chord(false, false, false, true, "\r"), "⌘↵");
        assert_eq!(
            chord(false, false, true, true, "c"),
            Action::CopyLink.keys()
        );
        assert_eq!(key_chips("⌘⇧N"), vec!["⌘", "⇧", "N"]);
        assert!(key_chips("Setting").is_empty());
    }

    #[test]
    fn arrows_wrap() {
        assert_eq!(moved(0, 1, 3), 1);
        assert_eq!(moved(2, 1, 3), 0);
        assert_eq!(moved(0, -1, 3), 2);
        assert_eq!(moved(0, 1, 0), 0);
    }

    #[test]
    fn commands_show_their_keys_and_unbuilt_ones_are_hidden() {
        let c = cmds();
        let h = c.iter().find(|i| i.kind == Kind::Command("go.home".into()));
        assert_eq!(h.map(|i| i.hint.as_str()), Some("⌘1"));
        assert!(
            !c.iter()
                .any(|i| i.kind == Kind::Command("playback.mute".into()))
        );
    }
}
