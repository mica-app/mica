//! YouTube's player keys as pure logic: a key press in, an action out. The view code in
//! `playback.rs` does the acting. Keys are spelled as in `mica_core::commands`
//! ("k", "space", "shift+,"), so a rebind or a cleared key from Settings wins.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    PlayPause,
    Seek(i32),
    Volume(i32),
    Mute,
    Full,
    Theatre,
    Mini,
    Captions,
    Pip,
    Cinema,
    Fill,
    ZoomFill,
    CopyText,
    Stats,
    Speed(i32),
    Percent(u8),
    Start,
    End,
    Frame(i32),
    AudioOnly,
    NextVideo,
    PrevVideo,
    Search,
    Help,
    Leave,
}

struct Row {
    act: Act,
    keys: &'static [&'static str],
    /// The registry command whose Settings rebind replaces `keys`.
    command: Option<&'static str>,
    help: &'static str,
}

const fn row(
    act: Act,
    keys: &'static [&'static str],
    command: Option<&'static str>,
    help: &'static str,
) -> Row {
    Row {
        act,
        keys,
        command,
        help,
    }
}

const TABLE: &[Row] = &[
    row(
        Act::PlayPause,
        &["k", "space"],
        Some("playback.play_pause"),
        "Space or K  Play or pause",
    ),
    row(
        Act::Seek(-10),
        &["j"],
        Some("playback.back_10"),
        "J  Back 10 seconds",
    ),
    row(
        Act::Seek(10),
        &["l"],
        Some("playback.forward_10"),
        "L  Forward 10 seconds",
    ),
    row(Act::Seek(-5), &["left"], None, "Left  Back 5 seconds"),
    row(Act::Seek(5), &["right"], None, "Right  Forward 5 seconds"),
    row(Act::Volume(5), &["up"], None, "Up  Volume up"),
    row(Act::Volume(-5), &["down"], None, "Down  Volume down"),
    row(Act::Mute, &["m"], Some("playback.mute"), "M  Mute"),
    row(
        Act::Full,
        &["f"],
        Some("playback.full_screen_video"),
        "F  Full screen",
    ),
    row(
        Act::Theatre,
        &["t"],
        Some("playback.theatre"),
        "T  Wide video",
    ),
    row(Act::Mini, &["i"], None, "I  Corner player"),
    row(
        Act::Captions,
        &["c"],
        Some("playback.captions"),
        "C  Captions",
    ),
    row(Act::Cinema, &["g"], Some("playback.cinema"), "G  Cinema"),
    row(
        Act::Fill,
        &["z"],
        Some("playback.fill_screen"),
        "Z  Fill the screen or show the whole picture",
    ),
    row(
        Act::ZoomFill,
        &[],
        Some("playback.zoom_fill"),
        "Option double click  Zoom to fill",
    ),
    row(
        Act::CopyText,
        &[],
        Some("playback.copy_text"),
        "Playback menu  Copy text from frame",
    ),
    row(
        Act::Stats,
        &[],
        Some("playback.stats"),
        "Shift Cmd S  Stats overlay",
    ),
    row(
        Act::Pip,
        &["p"],
        Some("playback.pip"),
        "P  Picture in picture",
    ),
    row(
        Act::Speed(1),
        &["shift+."],
        Some("playback.faster"),
        ">  Faster",
    ),
    row(
        Act::Speed(-1),
        &["shift+,"],
        Some("playback.slower"),
        "<  Slower",
    ),
    row(Act::Start, &["home"], None, "Home  Start of the video"),
    row(Act::End, &["end"], None, "End  End of the video"),
    row(Act::Frame(-1), &[","], None, ",  Back one frame"),
    row(Act::Frame(1), &["."], None, ".  Forward one frame"),
    row(
        Act::AudioOnly,
        &["a"],
        Some("playback.audio_only"),
        "A  Audio only",
    ),
    row(Act::NextVideo, &["shift+n"], None, "Shift N  Next video"),
    row(
        Act::PrevVideo,
        &["shift+p"],
        None,
        "Shift P  Previous video",
    ),
    row(Act::Search, &["/"], None, "/  Search"),
    row(Act::Help, &["shift+/"], None, "?  This list"),
    row(Act::Leave, &["esc"], None, "Esc  Leave full screen"),
];

/// 0 to 9 jump to that tenth of the video.
const DIGITS: &str = "0123456789";

/// `name` is the key without Shift ("k", "space", "left", ","), `shift` whether Shift is
/// down. `rebound` gives a command's keys when Settings changed them (empty: cleared).
pub fn act(name: &str, shift: bool, rebound: &dyn Fn(&str) -> Option<Vec<String>>) -> Option<Act> {
    let spelled = if shift {
        format!("shift+{name}")
    } else {
        name.to_owned()
    };
    if !shift && name.len() == 1 && DIGITS.contains(name) {
        return name.parse().ok().map(Act::Percent);
    }
    TABLE.iter().find_map(|r| {
        let hit = match r.command.and_then(rebound) {
            Some(keys) => keys.contains(&spelled),
            None => r.keys.contains(&spelled.as_str()),
        };
        hit.then_some(r.act)
    })
}

/// The lines of the `?` list, in table order; skips are as long as the setting says.
pub fn help_lines(skip: u8) -> Vec<String> {
    let mut v: Vec<String> = TABLE
        .iter()
        .map(|r| match r.act {
            Act::Seek(d) => format!(
                "{}  {} {} seconds",
                r.help.split("  ").next().unwrap_or_default(),
                if d < 0 { "Back" } else { "Forward" },
                skip_len(d, skip).abs()
            ),
            _ => r.help.to_owned(),
        })
        .collect();
    v.insert(7, "0 to 9  Jump to 0 to 90 percent".to_owned());
    v
}

/// J, L and the corner buttons (`Seek(±10)`) jump the whole skip length; the arrow keys
/// (`Seek(±5)`) half of it, at least one second.
pub fn skip_len(d: i32, skip: u8) -> i32 {
    let full = i32::from(skip);
    let len = if d.abs() >= 10 {
        full
    } else {
        (full / 2).max(1)
    };
    len * d.signum()
}

/// Where 0 to 9 jump to: a tenth of the length each.
pub fn percent_position(digit: u8, duration: f64) -> f64 {
    duration * f64::from(digit.min(9)) / 10.0
}

pub const SPEEDS: [f64; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// The next speed up (`dir` > 0) or down from `current`, staying within 0.25 to 2.
pub fn step_speed(current: f64, dir: i32) -> f64 {
    let i = SPEEDS
        .iter()
        .position(|s| (s - current).abs() < 0.01)
        .unwrap_or(3) as i32;
    SPEEDS[(i + dir.signum()).clamp(0, SPEEDS.len() as i32 - 1) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<Vec<String>> {
        None
    }

    #[test]
    fn youtube_keys_map_to_actions() {
        let cases = [
            ("space", false, Act::PlayPause),
            ("k", false, Act::PlayPause),
            ("j", false, Act::Seek(-10)),
            ("l", false, Act::Seek(10)),
            ("left", false, Act::Seek(-5)),
            ("right", false, Act::Seek(5)),
            ("up", false, Act::Volume(5)),
            ("down", false, Act::Volume(-5)),
            ("m", false, Act::Mute),
            ("f", false, Act::Full),
            ("t", false, Act::Theatre),
            ("i", false, Act::Mini),
            ("c", false, Act::Captions),
            ("c", false, Act::Captions),
            ("g", false, Act::Cinema),
            ("z", false, Act::Fill),
            (",", true, Act::Speed(-1)),
            (".", true, Act::Speed(1)),
            (",", false, Act::Frame(-1)),
            (".", false, Act::Frame(1)),
            ("a", false, Act::AudioOnly),
            ("home", false, Act::Start),
            ("end", false, Act::End),
            ("n", true, Act::NextVideo),
            ("p", true, Act::PrevVideo),
            ("/", false, Act::Search),
            ("/", true, Act::Help),
            ("esc", false, Act::Leave),
            ("0", false, Act::Percent(0)),
            ("9", false, Act::Percent(9)),
        ];
        for (k, s, a) in cases {
            assert_eq!(act(k, s, &none), Some(a), "{k} shift={s}");
        }
        assert_eq!(act("q", false, &none), None);
        assert_eq!(act("1", true, &none), None);
    }

    #[test]
    fn a_cleared_key_does_nothing_and_a_rebind_wins() {
        let cleared = |c: &str| (c == "playback.mute").then(Vec::new);
        assert_eq!(act("m", false, &cleared), None);
        let moved = |c: &str| (c == "playback.mute").then(|| vec!["z".to_owned()]);
        assert_eq!(act("m", false, &moved), None);
        assert_eq!(act("z", false, &moved), Some(Act::Mute));
        assert_eq!(act("space", false, &moved), Some(Act::PlayPause));
    }

    #[test]
    fn digits_jump_by_tenths() {
        assert_eq!(percent_position(5, 200.0), 100.0);
        assert_eq!(percent_position(0, 200.0), 0.0);
        assert_eq!(percent_position(9, 100.0), 90.0);
    }

    #[test]
    fn speed_steps_stay_in_range() {
        assert_eq!(step_speed(1.0, 1), 1.25);
        assert_eq!(step_speed(1.0, -1), 0.75);
        assert_eq!(step_speed(2.0, 1), 2.0);
        assert_eq!(step_speed(0.25, -1), 0.25);
    }

    #[test]
    fn every_action_is_listed_in_the_help() {
        assert!(help_lines(10).len() > TABLE.len());
    }

    #[test]
    fn skips_follow_the_setting_and_arrows_go_half() {
        assert_eq!((skip_len(10, 10), skip_len(-10, 10)), (10, -10));
        assert_eq!((skip_len(5, 10), skip_len(-5, 10)), (5, -5));
        assert_eq!((skip_len(10, 30), skip_len(-5, 30)), (30, -15));
        assert_eq!(skip_len(5, 5), 2);
        assert!(help_lines(30).contains(&"L  Forward 30 seconds".to_owned()));
        assert!(help_lines(30).contains(&"Left  Back 15 seconds".to_owned()));
    }
}
