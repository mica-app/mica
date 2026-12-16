//! `cargo xtask gate contrast`: the token rules (same code as mica-app's build script)
//! plus a check that DESIGN.md and design/tokens.json list the same colours.

use crate::tokens;
use serde_json::Value;
use std::path::Path;

/// Cells of a Markdown table row, trimmed; `None` for other lines.
fn cells(line: &str) -> Option<Vec<&str>> {
    let l = line.trim();
    let inner = l.strip_prefix('|')?.strip_suffix('|')?;
    Some(inner.split('|').map(str::trim).collect())
}

fn cmp(out: &mut Vec<String>, what: String, md: &str, tok: &Value) {
    if tok.as_str().map(str::to_ascii_uppercase) != Some(md.to_ascii_uppercase()) {
        out.push(format!("{what}: DESIGN.md {md}, tokens.json {tok}"));
    }
}

/// Every colour where DESIGN.md and tokens.json differ.
pub fn drift(design_md: &str, t: &Value) -> Vec<String> {
    let mut out = vec![];
    let mut palette_cols: Vec<(String, String)> = vec![];
    let mut seen = (0, 0, 0);
    for line in design_md.lines() {
        let Some(c) = cells(line) else { continue };
        if c.first() == Some(&"Token") {
            // "Cinema dark", "Paper light", ...
            palette_cols = c[2..]
                .iter()
                .filter_map(|h| {
                    let (theme, mode) = h.split_once(' ')?;
                    Some((theme.to_ascii_lowercase(), mode.to_ascii_lowercase()))
                })
                .collect();
        } else if let Some(role) = c
            .first()
            .and_then(|r| r.strip_prefix('`')?.strip_suffix('`'))
        {
            for ((theme, mode), v) in palette_cols.iter().zip(&c[2..]) {
                cmp(
                    &mut out,
                    format!("{theme} {mode} {role}"),
                    v,
                    &t["palettes"][theme][mode][role],
                );
                seen.0 += 1;
            }
        } else if c.len() == 4 && c[1].starts_with('#') && c[2].starts_with('#') {
            let name = c[0].to_ascii_lowercase();
            let a = t["accents"]
                .as_array()
                .and_then(|a| a.iter().find(|x| x["name"] == name.as_str()));
            match a {
                Some(a) => {
                    cmp(&mut out, format!("accent {name}"), c[1], &a["acc"]);
                    cmp(
                        &mut out,
                        format!("accent {name} on_acc"),
                        c[2],
                        &a["on_acc"],
                    );
                }
                None => out.push(format!("accent {name} is in DESIGN.md but not tokens.json")),
            }
            seen.1 += 1;
        } else if c.len() == 4 && c[1].starts_with('#') && c[3].starts_with('#') {
            for (label, fill) in [(c[0], c[1]), (c[2], c[3])] {
                let pane: String = label
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(char::is_ascii_alphabetic)
                    .collect::<String>()
                    .to_ascii_lowercase();
                let tile = t["tiles"]
                    .as_array()
                    .and_then(|a| a.iter().find(|x| x["pane"] == pane.as_str()));
                match tile {
                    Some(tile) => cmp(&mut out, format!("tile {pane}"), fill, &tile["fill"]),
                    None => out.push(format!("tile {pane} is in DESIGN.md but not tokens.json")),
                }
                seen.2 += 1;
            }
        }
    }
    if seen != (36, 6, 8) {
        out.push(format!(
            "DESIGN.md tables not found as expected (palette cells {}, accents {}, tiles {}; want 36, 6, 8)",
            seen.0, seen.1, seen.2
        ));
    }
    out
}

pub fn gate(root: &Path) -> Result<(), String> {
    let read = |p: &str| std::fs::read_to_string(root.join(p)).map_err(|e| format!("{p}: {e}"));
    let t: Value = serde_json::from_str(&read("design/tokens.json")?)
        .map_err(|e| format!("design/tokens.json: {e}"))?;
    let mut problems = tokens::check(&t);
    problems.extend(drift(&read("DESIGN.md")?, &t));
    problems.extend(mica_core::surface::contrast_problems());
    if let Err(e) = tokens::generate(&t) {
        problems.push(format!("generating tokens.rs: {e}"));
    }
    if problems.is_empty() {
        println!(
            "gate contrast: ok (6 palettes, 6 accents, 8 tiles, badge text; 16 Look surfaces x 8 \
             colours; DESIGN.md colour tables match; sizes and type are range-checked, not compared with DESIGN.md)"
        );
        Ok(())
    } else {
        Err(format!(
            "gate contrast failed:\n  {}",
            problems.join("\n  ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real() -> (String, Value) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let md = std::fs::read_to_string(root.join("DESIGN.md")).unwrap();
        let t = serde_json::from_str(
            &std::fs::read_to_string(root.join("design/tokens.json")).unwrap(),
        )
        .unwrap();
        (md, t)
    }

    #[test]
    fn design_md_and_tokens_agree() {
        let (md, t) = real();
        assert_eq!(drift(&md, &t), Vec::<String>::new());
    }

    #[test]
    fn a_changed_colour_is_reported() {
        let (md, mut t) = real();
        t["palettes"]["classic"]["light"]["mute"] = "#777777".into();
        t["accents"][3]["acc"] = "#1F9E90".into();
        t["tiles"][4]["fill"] = "#000000".into();
        let d = drift(&md, &t);
        assert_eq!(d.len(), 3, "{d:?}");
    }
}
