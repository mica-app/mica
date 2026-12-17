//! What a person likes, worked out on this Mac from their own watches and searches, by plain
//! counting: which channels, how often and how lately (half-life about 60 days, a little more
//! for finished videos, less for ones left early), and which words and pairs of words their
//! titles and searches use more than their own data in general does (a word in every title says
//! nothing; a word in a few says a lot). No model, no service, no language list: it works the
//! same for English, Hindi, Tamil and Japanese. The profile is a few hundred KB at most.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub const HALF_LIFE_DAYS: f64 = 60.0;
const DAY_MS: f64 = 86_400_000.0;
/// Fewer watches than this and nothing personal is shown.
pub const MIN_EVENTS: u32 = 20;
const MAX_CHANNELS: usize = 300;
const MAX_TERMS: usize = 1500;
const RECENT: usize = 200;
const SEARCH_WEIGHT: f64 = 2.0;
/// Music counts for taste but less than what was watched on YouTube itself.
pub const MUSIC_WEIGHT: f64 = 0.35;

fn decay(from: i64, to: i64) -> f64 {
    0.5f64.powf((to - from).max(0) as f64 / DAY_MS / HALF_LIFE_DAYS)
}

/// How much one watch counts: finished videos a little more, ones left early less.
pub fn watch_weight(seconds_watched: f64, duration_s: Option<f64>, music: bool) -> f64 {
    let mut w = if music { MUSIC_WEIGHT } else { 1.0 };
    if let Some(d) = duration_s.filter(|d| *d > 30.0)
        && seconds_watched > 0.0
    {
        let f = seconds_watched / d;
        if f >= 0.8 {
            w *= 1.25;
        } else if f < 0.15 {
            w *= 0.5;
        }
    }
    w
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelTaste {
    /// Lowercase, for matching.
    pub key: String,
    pub name: String,
    /// Decayed watches at the profile's time.
    pub s: f64,
    pub last: i64,
    /// Newest video watched there, for "Because you watch…".
    pub video: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Term {
    pub t: String,
    pub s: f64,
    /// In how many of the person's titles and searches it occurs.
    pub df: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Taste {
    pub v: u32,
    /// The time the decayed numbers are as of.
    pub at: i64,
    /// Watches and searches that went into it.
    pub n: u32,
    pub channels: Vec<ChannelTaste>,
    pub words: Vec<Term>,
    pub pairs: Vec<Term>,
    /// The newest watched videos, newest first: never offered again.
    pub recent: Vec<String>,
}

// ---- Words ----

const STOP: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "you",
    "your",
    "this",
    "that",
    "from",
    "how",
    "what",
    "why",
    "are",
    "was",
    "not",
    "its",
    "our",
    "his",
    "her",
    "who",
    "can",
    "all",
    "has",
    "have",
    "but",
    "out",
    "official",
    "video",
    "videos",
    "full",
    "episode",
    "part",
    "new",
    "hd",
    "4k",
    "live",
    "ft",
    "feat",
    "vs",
    "का",
    "की",
    "के",
    "में",
    "है",
    "और",
    "से",
    "को",
    "पर",
    "एक",
    "ये",
    "यह",
    "कि",
    "ஒரு",
    "இந்த",
    "அது",
    "மற்றும்",
    "este",
    "los",
    "las",
    "una",
    "por",
    "der",
    "die",
    "das",
    "und",
    "mit",
    "les",
    "des",
    "une",
    "pour",
];

fn is_mark(c: char) -> bool {
    let u = c as u32;
    (0x0300..=0x036F).contains(&u)
        || (0x0900..=0x0DFF).contains(&u)
        || (0x064B..=0x065F).contains(&u)
}

fn is_word(c: char) -> bool {
    (c.is_alphanumeric() || is_mark(c) || c == '\u{200C}' || c == '\u{200D}')
        && c != '\u{0964}'
        && c != '\u{0965}'
}

fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x3040..=0x30FF).contains(&u) || (0x4E00..=0x9FFF).contains(&u)
}

/// The words of a title or search, lowercased; Japanese and Chinese runs become pairs of
/// characters. Numbers alone, one-letter words and filler words are dropped.
pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<String>| {
        if word.is_empty() {
            return;
        }
        let cjk: Vec<char> = word.chars().collect();
        if cjk.iter().any(|c| is_cjk(*c)) {
            if cjk.len() == 1 {
                out.push(word.clone());
            }
            for w in cjk.windows(2) {
                out.push(w.iter().collect());
            }
        } else if word.chars().count() >= 2
            && !word.chars().all(|c| c.is_ascii_digit())
            && !STOP.contains(&word.as_str())
        {
            out.push(word.clone());
        } else {
            // A dropped word still breaks a pair.
            out.push(String::new());
        }
        word.clear();
    };
    for c in text.chars() {
        if is_word(c) {
            if c != '\u{200C}' && c != '\u{200D}' {
                word.extend(c.to_lowercase());
            }
        } else {
            flush(&mut word, &mut out);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// The distinct words and the distinct neighbouring pairs of a text.
fn terms(text: &str) -> (HashSet<String>, HashSet<String>) {
    let toks = tokens(text);
    let mut w = HashSet::new();
    let mut p = HashSet::new();
    for (i, t) in toks.iter().enumerate() {
        if t.is_empty() {
            continue;
        }
        w.insert(t.clone());
        if let Some(n) = toks.get(i + 1).filter(|n| !n.is_empty()) {
            p.insert(format!("{t} {n}"));
        }
    }
    (w, p)
}

// ---- Building and updating ----

/// Counts a whole history in one pass over the newest watches first or in any order.
pub struct Builder {
    now: i64,
    n: u32,
    channels: HashMap<String, ChannelTaste>,
    words: HashMap<String, (f64, u32)>,
    pairs: HashMap<String, (f64, u32)>,
    recent: Vec<(i64, String)>,
}

/// Words seen once never become taste; they are dropped when the table grows large so a
/// history of 200,000 videos is counted in a few MB.
const PRUNE_AT: usize = 150_000;

fn prune(m: &mut HashMap<String, (f64, u32)>) {
    if m.len() > PRUNE_AT {
        m.retain(|_, (_, df)| *df > 1);
    }
}

impl Builder {
    pub fn new(now: i64) -> Builder {
        Builder {
            now,
            n: 0,
            channels: HashMap::new(),
            words: HashMap::new(),
            pairs: HashMap::new(),
            recent: Vec::new(),
        }
    }

    fn terms(&mut self, title: &str, w: f64) {
        let (words, pairs) = terms(title);
        for t in words {
            let e = self.words.entry(t).or_insert((0.0, 0));
            e.0 += w;
            e.1 += 1;
        }
        for t in pairs {
            let e = self.pairs.entry(t).or_insert((0.0, 0));
            e.0 += w;
            e.1 += 1;
        }
        if self.n.is_multiple_of(5000) {
            prune(&mut self.words);
            prune(&mut self.pairs);
        }
    }

    pub fn watch(&mut self, video: &str, channel: &str, title: &str, at: i64, weight: f64) {
        let w = weight * decay(at, self.now);
        self.n += 1;
        let key = channel.trim().to_lowercase();
        if !key.is_empty() {
            let c = self
                .channels
                .entry(key.clone())
                .or_insert_with(|| ChannelTaste {
                    key,
                    name: channel.trim().to_owned(),
                    s: 0.0,
                    last: 0,
                    video: String::new(),
                });
            c.s += w;
            if at >= c.last {
                c.last = at;
                c.video = video.to_owned();
            }
        }
        self.terms(title, w);
        self.recent.push((at, video.to_owned()));
        if self.recent.len() > RECENT * 4 {
            self.recent.sort_by_key(|r| std::cmp::Reverse(r.0));
            self.recent.truncate(RECENT);
        }
    }

    pub fn search(&mut self, query: &str, at: i64) {
        self.n += 1;
        let w = SEARCH_WEIGHT * decay(at, self.now);
        self.terms(query, w);
    }

    pub fn finish(mut self) -> Taste {
        self.recent.sort_by_key(|r| std::cmp::Reverse(r.0));
        self.recent.truncate(RECENT);
        let mut channels: Vec<ChannelTaste> = self.channels.into_values().collect();
        channels.sort_by(|a, b| b.s.total_cmp(&a.s).then_with(|| a.key.cmp(&b.key)));
        channels.truncate(MAX_CHANNELS);
        let n = self.n;
        let top = |m: HashMap<String, (f64, u32)>| -> Vec<Term> {
            let mut v: Vec<Term> = m
                .into_iter()
                .filter(|(_, (_, df))| *df >= 2)
                .map(|(t, (s, df))| Term { t, s, df })
                .collect();
            v.sort_by(|a, b| {
                let (x, y) = (a.s * idf(n, a.df), b.s * idf(n, b.df));
                y.total_cmp(&x).then_with(|| a.t.cmp(&b.t))
            });
            v.truncate(MAX_TERMS);
            v
        };
        Taste {
            v: 1,
            at: self.now,
            n,
            channels,
            words: top(self.words),
            pairs: top(self.pairs),
            recent: self.recent.into_iter().map(|r| r.1).collect(),
        }
    }
}

/// How special a word is among everything this person watches and searches.
fn idf(n: u32, df: u32) -> f64 {
    ((f64::from(n) + 1.0) / (f64::from(df) + 1.0)).ln().max(0.0)
}

impl Taste {
    pub fn is_usable(&self) -> bool {
        self.n >= MIN_EVENTS && !self.channels.is_empty()
    }

    fn age_to(&mut self, now: i64) {
        if now <= self.at {
            return;
        }
        let f = decay(self.at, now);
        for c in &mut self.channels {
            c.s *= f;
        }
        for t in self.words.iter_mut().chain(self.pairs.iter_mut()) {
            t.s *= f;
        }
        self.at = now;
    }

    /// One more watched video, counted at once: the profile moves as the person watches.
    pub fn add_watch(&mut self, video: &str, channel: &str, title: &str, at: i64, weight: f64) {
        self.age_to(at);
        self.n += 1;
        let w = weight * decay(at, self.at);
        let key = channel.trim().to_lowercase();
        if !key.is_empty() {
            match self.channels.iter_mut().find(|c| c.key == key) {
                Some(c) => {
                    c.s += w;
                    c.last = at;
                    c.video = video.to_owned();
                }
                None => {
                    self.channels.push(ChannelTaste {
                        key,
                        name: channel.trim().to_owned(),
                        s: w,
                        last: at,
                        video: video.to_owned(),
                    });
                    if self.channels.len() > MAX_CHANNELS {
                        self.channels.sort_by(|a, b| b.s.total_cmp(&a.s));
                        self.channels.truncate(MAX_CHANNELS);
                    }
                }
            }
        }
        self.channels
            .sort_by(|a, b| b.s.total_cmp(&a.s).then_with(|| a.key.cmp(&b.key)));
        let (words, pairs) = terms(title);
        for (list, set) in [(&mut self.words, words), (&mut self.pairs, pairs)] {
            for t in set {
                if let Some(x) = list.iter_mut().find(|x| x.t == t) {
                    x.s += w;
                    x.df += 1;
                // A new word waits at df 1 and counts once it comes back.
                } else if list.len() < MAX_TERMS + 200 {
                    list.push(Term { t, s: w, df: 1 });
                }
            }
        }
        self.recent.retain(|v| v != video);
        self.recent.insert(0, video.to_owned());
        self.recent.truncate(RECENT);
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Option<Taste> {
        serde_json::from_str::<Taste>(s).ok().filter(|t| t.v == 1)
    }
}

// ---- Scoring ----

/// A profile ready to score videos: every number between 0 and 1.
pub struct Scorer {
    channels: HashMap<String, f64>,
    words: HashMap<String, f64>,
    pairs: HashMap<String, f64>,
    pub recent: HashSet<String>,
}

fn weights(list: &[Term], n: u32) -> HashMap<String, f64> {
    let raw: Vec<(String, f64)> = list
        .iter()
        .filter(|t| t.df >= 2)
        .map(|t| (t.t.clone(), t.s * idf(n, t.df)))
        .collect();
    let max = raw.iter().map(|r| r.1).fold(0.0, f64::max);
    if max <= 0.0 {
        return HashMap::new();
    }
    raw.into_iter().map(|(t, s)| (t, s / max)).collect()
}

impl Scorer {
    pub fn new(t: &Taste) -> Scorer {
        let max = t.channels.iter().map(|c| c.s).fold(0.0, f64::max);
        Scorer {
            channels: t
                .channels
                .iter()
                .filter(|_| max > 0.0)
                .map(|c| (c.key.clone(), c.s / max))
                .collect(),
            words: weights(&t.words, t.n),
            pairs: weights(&t.pairs, t.n),
            recent: t.recent.iter().cloned().collect(),
        }
    }

    pub fn channel(&self, name: &str) -> f64 {
        self.channels
            .get(&name.trim().to_lowercase())
            .copied()
            .unwrap_or(0.0)
    }

    /// How much the words of a title match, and the strongest match.
    pub fn topic(&self, title: &str) -> (f64, Option<String>) {
        let (w, p) = terms(title);
        let mut hits: Vec<(f64, &String)> = w
            .iter()
            .filter_map(|t| self.words.get(t).map(|s| (*s, t)))
            .chain(
                p.iter()
                    .filter_map(|t| self.pairs.get(t).map(|s| (*s * 1.4, t))),
            )
            .collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        let sum: f64 = hits.iter().take(3).map(|h| h.0).sum();
        ((sum / 1.5).min(1.0), hits.first().map(|h| h.1.clone()))
    }

    /// 0 to 1: how much this video looks like what the person watches.
    pub fn score(&self, channel: &str, title: &str) -> f64 {
        0.55 * self.channel(channel).sqrt() + 0.45 * self.topic(title).0.sqrt()
    }
}

/// A video to rank: what Home already fetched.
#[derive(Debug, Clone)]
pub struct Cand {
    pub id: String,
    pub title: String,
    pub channel: String,
}

/// The order a row should show `cands` in: best match first, but never one channel or one
/// topic filling the row, nothing just watched, and about one in five places left for a
/// channel the person has not watched (the best of those by topic). Returns indexes; videos
/// that were just watched are left out.
pub fn rank(cands: &[Cand], s: &Scorer) -> Vec<usize> {
    struct C {
        i: usize,
        score: f64,
        channel: String,
        topic: Option<String>,
        new: bool,
    }
    let mut pool: Vec<C> = cands
        .iter()
        .enumerate()
        .filter(|(_, c)| !s.recent.contains(&c.id))
        .map(|(i, c)| {
            let (_, topic) = s.topic(&c.title);
            C {
                i,
                score: s.score(&c.channel, &c.title),
                channel: c.channel.trim().to_lowercase(),
                topic,
                new: s.channel(&c.channel) == 0.0,
            }
        })
        .collect();
    let mut out = Vec::with_capacity(pool.len());
    let mut per_channel: HashMap<String, u32> = HashMap::new();
    let mut per_topic: HashMap<String, u32> = HashMap::new();
    while !pool.is_empty() {
        let place = out.len();
        let want_new = place % 5 == 4;
        let eff = |c: &C| -> f64 {
            let a = per_channel.get(&c.channel).copied().unwrap_or(0);
            let b = c
                .topic
                .as_ref()
                .and_then(|t| per_topic.get(t))
                .copied()
                .unwrap_or(0);
            c.score * 0.55f64.powi(a as i32) * 0.8f64.powi(b as i32)
        };
        let pick = |pool: &[C], only_new: bool| -> Option<usize> {
            pool.iter()
                .enumerate()
                .filter(|(_, c)| !only_new || c.new)
                .max_by(|(_, a), (_, b)| eff(a).total_cmp(&eff(b)).then_with(|| b.i.cmp(&a.i)))
                .map(|(k, _)| k)
        };
        let k = if want_new {
            pick(&pool, true).or_else(|| pick(&pool, false))
        } else {
            pick(&pool, false)
        };
        let Some(k) = k else { break };
        let c = pool.swap_remove(k);
        *per_channel.entry(c.channel.clone()).or_insert(0) += 1;
        if let Some(t) = &c.topic {
            *per_topic.entry(t.clone()).or_insert(0) += 1;
        }
        out.push(c.i);
    }
    out
}

// ---- Rows and categories ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Interest {
    /// "Because you watch X": the videos related to the one watched last there.
    Because { channel: String, video: String },
    /// "More about football": a search for the words.
    About { query: String },
}

/// The extra rows for Home: up to two about channels the person keeps coming back to and up
/// to two about topics they keep meeting, nothing from outside their own words.
pub fn interests(t: &Taste, never: &[String]) -> Vec<Interest> {
    if !t.is_usable() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for c in t.channels.iter().filter(|c| !c.video.is_empty()).take(2) {
        out.push(Interest::Because {
            channel: c.name.clone(),
            video: c.video.clone(),
        });
    }
    for q in topics(t, never, &[]).into_iter().take(2) {
        out.push(Interest::About { query: q });
    }
    out
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The topics the person comes back to, strongest first, as names fit for a category or a
/// search: pairs of words first, then single words that no pair already covers.
pub fn topics(t: &Taste, never: &[String], have: &[String]) -> Vec<String> {
    let n = t.n;
    let names: HashSet<String> = t
        .channels
        .iter()
        .flat_map(|c| tokens(&c.name))
        .filter(|w| !w.is_empty())
        .collect();
    let blocked = |q: &str| {
        let q = q.to_lowercase();
        never.iter().chain(have).any(|x| {
            let x = x.to_lowercase();
            x == q || x.contains(&q) || q.contains(&x)
        })
    };
    let rank = |list: &[Term]| -> Vec<(f64, String)> {
        let mut v: Vec<(f64, String)> = list
            .iter()
            .filter(|x| x.df >= 3)
            .map(|x| (x.s * idf(n, x.df), x.t.clone()))
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        v
    };
    let mut out: Vec<String> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let fresh = |q: &str, used: &HashSet<String>| {
        q.split(' ')
            .all(|w| !names.contains(w) && !used.contains(w))
    };
    for (_, q) in rank(&t.pairs).into_iter().take(40) {
        if out.len() >= 8 {
            break;
        }
        if fresh(&q, &used) && !blocked(&q) {
            used.extend(q.split(' ').map(str::to_owned));
            out.push(q);
        }
    }
    for (_, q) in rank(&t.words).into_iter().take(60) {
        if out.len() >= 10 {
            break;
        }
        if q.chars().count() >= 3 && fresh(&q, &used) && !blocked(&q) {
            used.insert(q.clone());
            out.push(q);
        }
    }
    // Strongest first overall by the order they were found: pairs, then words.
    out.into_iter().map(|q| capitalised(&q)).collect()
}

/// Categories to offer in Settings > Home (up to six), none already on Home or never shown.
pub fn propose(t: &Taste, have: &[String], never: &[String]) -> Vec<String> {
    if !t.is_usable() {
        return Vec::new();
    }
    topics(t, never, have).into_iter().take(6).collect()
}

#[cfg(test)]
mod tests;
