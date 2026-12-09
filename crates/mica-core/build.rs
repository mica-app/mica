//! Turns the vendored base16 schemes (third_party/base16-schemes, MIT, tinted-theming)
//! into `community.rs`: one table row per scheme that passes the colour bans and the
//! contrast minimums, using the same rules as the design tokens. Files are data only.

#[allow(dead_code)]
#[path = "../mica-app/build/tokens.rs"]
mod tokens;

use std::fmt::Write;
use std::path::PathBuf;

fn mix(a: u32, b: u32, pct: u32) -> u32 {
    let ch = |s: u32| ((((a >> s) & 255) * (100 - pct) + ((b >> s) & 255) * pct + 50) / 100) << s;
    ch(16) | ch(8) | ch(0)
}

fn rgb(c: u32) -> [f64; 3] {
    [(c >> 16) & 255, (c >> 8) & 255, c & 255].map(|v| f64::from(v) / 255.0)
}

fn hue(c: u32) -> f64 {
    let [r, g, b] = rgb(c);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    }
}

/// Stricter than the token rule for near-black and near-white backgrounds: any visible
/// tint in a banned hue counts (a dark purple background is still purple).
fn tinted_banned(c: u32) -> bool {
    let [r, g, b] = rgb(c);
    let chroma = r.max(g).max(b) - r.min(g).min(b);
    let h = hue(c);
    chroma >= 0.05 && (!(18.0..250.0).contains(&h))
}

fn family(c: u32) -> &'static str {
    let [r, g, b] = rgb(c);
    let h = hue(c);
    if r.max(g).max(b) - r.min(g).min(b) < 0.2 {
        "Neutral"
    } else if h < 40.0 {
        "Orange"
    } else if h < 70.0 {
        "Yellow"
    } else if h < 165.0 {
        "Green"
    } else if h < 200.0 {
        "Teal"
    } else {
        "Blue"
    }
}

struct Scheme {
    name: String,
    author: String,
    pal: Vec<(String, u32)>,
}

fn parse(text: &str) -> Option<Scheme> {
    let (mut name, mut author, mut pal) = (None, String::new(), vec![]);
    let unq = |s: &str| s.trim().trim_matches('"').to_owned();
    for line in text.lines() {
        let Some((k, raw)) = line.trim().split_once(':') else {
            continue;
        };
        match k {
            "name" => name = Some(unq(raw)),
            // Keep the name; drop e-mail addresses and links in brackets.
            "author" => {
                let a = unq(raw);
                let a = a.split(" (").next().unwrap_or("");
                author = a.split(" <").next().unwrap_or("").trim().to_owned();
            }
            k if k.starts_with("base") && k.len() == 6 => {
                let v = raw.split('"').nth(1).unwrap_or("");
                if let Ok(c) = tokens::hex(v) {
                    pal.push((k.to_owned(), c));
                }
            }
            _ => {}
        }
    }
    if author.is_empty() {
        author = "tinted-theming contributors".to_owned();
    }
    Some(Scheme {
        name: name?,
        author,
        pal,
    })
}

fn main() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/base16-schemes");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={}", dir.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|e| e == "yaml"));
    files.sort();
    let (mut out, mut keep) = (String::new(), String::new());
    let total = files.len();
    let mut passed = 0;
    for f in &files {
        let Some(s) = std::fs::read_to_string(f).ok().and_then(|t| parse(&t)) else {
            continue;
        };
        let get = |k: &str| s.pal.iter().find(|(n, _)| n == k).map(|p| p.1);
        let (Some(bg), Some(soft), Some(line)) = (get("base00"), get("base01"), get("base02"))
        else {
            continue;
        };
        if [bg, soft]
            .iter()
            .any(|&c| tokens::banned_hue(c).is_some() || tinted_banned(c))
        {
            continue;
        }
        let ok_text = |c: u32| {
            tokens::contrast(c, bg) >= tokens::TEXT_MIN
                && tokens::contrast(c, soft) >= tokens::TEXT_MIN
        };
        let Some(ink) = ["base05", "base06", "base07"]
            .iter()
            .filter_map(|k| get(k))
            .find(|&c| ok_text(c))
        else {
            continue;
        };
        let Some(acc) = ["base0D", "base0C", "base0B", "base0A"]
            .iter()
            .filter_map(|k| get(k))
            .find(|&c| {
                tokens::banned_hue(c).is_none()
                    && tokens::contrast(c, bg) >= 3.0
                    && tokens::contrast(c, soft) >= 3.0
            })
        else {
            continue;
        };
        let mute = ["base03", "base04"]
            .iter()
            .filter_map(|k| get(k))
            .find(|&c| ok_text(c))
            .or_else(|| (68..=100).map(|p| mix(bg, ink, p)).find(|&c| ok_text(c)))
            .unwrap_or(ink);
        let on_acc = if tokens::contrast(0x111417, acc) >= tokens::contrast(0xFFFFFF, acc) {
            0x111417
        } else {
            0xFFFFFF
        };
        if tokens::contrast(on_acc, acc) < tokens::TEXT_MIN {
            continue;
        }
        // A selection colour in a banned hue is replaced by a neutral mix, not the scheme.
        let line = if tokens::banned_hue(line).is_some() {
            mix(bg, ink, 16)
        } else {
            line
        };
        let hov = mix(soft, ink, 8);
        // Dark when the background is closer to black than to white.
        let dark = tokens::contrast(bg, 0) < tokens::contrast(bg, 0xFFFFFF);
        let id = f
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        passed += 1;
        let _ = writeln!(keep, "{id}");
        let fam = family(acc);
        let accent = match fam {
            "Teal" => "teal",
            "Green" => "green",
            "Yellow" => "yellow",
            "Orange" => "amber",
            _ => "blue",
        };
        let group = format!("{} / {fam}", if dark { "Dark" } else { "Light" });
        let base = if dark { "cinema" } else { "classic" };
        let _ = writeln!(
            out,
            "    Theme {{ id: \"b16-{id}\", name: {:?}, group: {group:?}, author: {:?}, dark: {dark}, bg: 0x{bg:06X}, ink: 0x{ink:06X}, mute: 0x{mute:06X}, line: 0x{line:06X}, soft: 0x{soft:06X}, hov: 0x{hov:06X}, acc: 0x{acc:06X}, on_acc: 0x{on_acc:06X}, base: {base:?}, accent: {accent:?}, background: \"\", dim: 30, card: \"medium\", radius: 12, density: \"regular\", cursor: \"system\", grad: [0; 3] }},",
            s.name, s.author
        );
    }
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let src = format!(
        "/// Vendored base16 schemes before filtering ({passed} pass the colour and contrast rules).\npub const SCHEMES_TOTAL: usize = {total};\npub static COMMUNITY: &[Theme] = &[\n{out}];\n"
    );
    std::fs::write(out_dir.join("community.rs"), src).expect("write community.rs");
    std::fs::write(out_dir.join("kept.txt"), keep).expect("write kept.txt");
}
