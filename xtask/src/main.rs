//! Developer commands (technical plan §2, §12).
//!
//! - `cargo xtask bundle`: release build of `mica-app`, assembled into `target/Mica.app`,
//!   ad-hoc signed with the hardened runtime and verified.
//! - `cargo xtask gate contrast`: design token contrast, banned colours, DESIGN.md match.
//! - `cargo xtask gate size`: the compressed `.dmg` of the bundle against 15 MB.
//! - `cargo xtask gate start`: median warm start over 10 hidden launches against 0.5 s.
//! - `cargo xtask gate ram`: memory on Home, playing and after leaving a video, hidden and
//!   muted; needs the network.
//! - `cargo xtask run`: `bundle`, then open the app in the background (`open -g -j`), so it
//!   never takes focus.

mod contrast;
mod gates;
mod ram;
#[path = "../../crates/mica-app/build/tokens.rs"]
mod tokens;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BUNDLE_ID: &str = "app.mica.Mica";
const MIN_MACOS: &str = "14.0";
/// The app icon master (DESIGN.md §7).
const ICON_SVG: &str = "design/icons/mica-reel-less.svg";

type Result<T = ()> = std::result::Result<T, String>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("bundle") => bundle().map(|app| println!("{}", app.display())),
        Some("run") => {
            bundle().and_then(|app| run("/usr/bin/open", &["-g", "-j", path_str(&app)?]))
        }
        Some("gate") => match args.get(1).map(String::as_str) {
            Some("contrast") => contrast::gate(&root()),
            Some("size") => bundle().and_then(|app| gates::size(&app, &root().join("target"))),
            Some("start") => bundle().and_then(|app| gates::start(&app, &root().join("target"))),
            Some("ram") => build("test-hooks").and_then(|app| ram::gate(&app)),
            _ => Err("usage: cargo xtask gate contrast | size | start | ram".into()),
        },
        _ => Err("usage: cargo xtask bundle | run | gate contrast|size|start|ram".into()),
    };
    if let Err(e) = r {
        eprintln!("xtask: {e}");
        std::process::exit(1);
    }
}

fn root() -> PathBuf {
    // xtask/ sits at the workspace root. Read the manifest dir at run time: with a shared
    // CARGO_TARGET_DIR the xtask binary may have been built in another worktree.
    let dir =
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    Path::new(&dir)
        .parent()
        .expect("xtask lives inside the workspace")
        .to_path_buf()
}

fn path_str(p: &Path) -> Result<&str> {
    p.to_str()
        .ok_or_else(|| format!("non-UTF-8 path {}", p.display()))
}

fn run(cmd: &str, args: &[&str]) -> Result {
    // Tools report problems on stderr; their stdout (sips, qlmanage) is noise here.
    let st = Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{cmd} {} failed ({st})", args.join(" ")))
    }
}

fn io<T>(what: &str, r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| format!("{what}: {e}"))
}

fn bundle() -> Result<PathBuf> {
    // MICA_FEATURES=test-hooks makes a bundle for hidden tests; releases leave it unset.
    build(&std::env::var("MICA_FEATURES").unwrap_or_default())
}

fn build(features: &str) -> Result<PathBuf> {
    let root = root();
    // Two jobs by default keep the machine responsive during a build.
    let jobs = std::env::var("CARGO_BUILD_JOBS").unwrap_or_else(|_| "2".into());
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    // MICA_PROFILE=measure: no fat LTO, so helpers measuring memory rebuild in seconds,
    // not minutes. Releases stay on the default `release` profile.
    let profile = std::env::var("MICA_PROFILE").unwrap_or_else(|_| "release".into());
    run(
        &cargo,
        &[
            "build",
            "--profile",
            &profile,
            "-p",
            "mica-app",
            "--features",
            features,
            "-j",
            &jobs,
        ],
    )?;

    // Honour a shared CARGO_TARGET_DIR so every worktree reuses one build cache.
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    let app = if profile == "release" {
        target.join("Mica.app")
    } else {
        target.join(&profile).join("Mica.app")
    };
    let contents = app.join("Contents");
    if app.exists() {
        io("remove old bundle", fs::remove_dir_all(&app))?;
    }
    let (macos, res) = (contents.join("MacOS"), contents.join("Resources"));
    io("create bundle", fs::create_dir_all(&macos))?;
    io("create bundle", fs::create_dir_all(&res))?;
    io(
        "copy binary",
        fs::copy(target.join(&profile).join("mica"), macos.join("mica")),
    )?;

    // Optional resources: fonts, icon PNGs and the intro, once their tracks land.
    let extra = root.join("crates/mica-app/resources");
    if extra.is_dir() {
        copy_dir(&extra, &res)?;
    }
    let icon = match app_icon(&root, &target) {
        Ok(icns) => {
            io("copy icon", fs::copy(&icns, res.join("AppIcon.icns")))?;
            true
        }
        Err(e) => {
            eprintln!("xtask: warning: no app icon ({e})");
            false
        }
    };
    io(
        "write Info.plist",
        fs::write(contents.join("Info.plist"), info_plist(icon)),
    )?;

    // Ad-hoc signature with the hardened runtime; the permanent self-signed identity and
    // the sandbox entitlements (crates/mica-app/Mica.entitlements) come with releases.
    // Never --deep: it signs nested code with the wrong options.
    let a = path_str(&app)?;
    // MICA_SIGN=release signs with the "Mica Release" certificate (its SHA-1) from the
    // owner's login Keychain: the only signature the updater accepts. Other builds stay ad hoc.
    let identity = if std::env::var("MICA_SIGN").as_deref() == Ok("release") {
        "A7D25213D739F44DE7E76F28BE57ECCFDE3F5F21"
    } else {
        "-"
    };
    run(
        "/usr/bin/codesign",
        &[
            "--force",
            "--options",
            "runtime",
            "--timestamp=none",
            "-s",
            identity,
            a,
        ],
    )?;
    run(
        "/usr/bin/codesign",
        &["--verify", "--strict", "--verbose=2", a],
    )?;
    Ok(app)
}

fn copy_dir(from: &Path, to: &Path) -> Result {
    for e in io("read resources", fs::read_dir(from))? {
        let e = io("read resources", e)?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let kind = io("read resources", e.file_type())?;
        if kind.is_symlink() {
            // A link could pull files from outside the resources folder into the app.
            eprintln!("xtask: warning: skipping symlink {}", src.display());
        } else if kind.is_dir() {
            io("create resources", fs::create_dir_all(&dst))?;
            copy_dir(&src, &dst)?;
        } else {
            io("copy resource", fs::copy(&src, &dst))?;
        }
    }
    Ok(())
}

/// `AppIcon.icns` rendered from the SVG master with the system tools (Quick Look renders
/// SVG, `sips` resizes, `iconutil` packs), cached in `target/` until the SVG changes.
fn app_icon(root: &Path, target: &Path) -> Result<PathBuf> {
    let svg = root.join(ICON_SVG);
    let out = target.join("icon");
    let icns = out.join("AppIcon.icns");
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    if modified(&icns).is_some() && modified(&icns) >= modified(&svg) {
        return Ok(icns);
    }
    let set = out.join("AppIcon.iconset");
    if set.exists() {
        io("clear iconset", fs::remove_dir_all(&set))?;
    }
    io("create iconset", fs::create_dir_all(&set))?;
    let (s, o) = (path_str(&svg)?, path_str(&out)?);
    run("/usr/bin/qlmanage", &["-t", "-s", "1024", "-o", o, s])?;
    let master = out.join(format!(
        "{}.png",
        svg.file_name().and_then(|n| n.to_str()).unwrap_or("")
    ));
    if !master.exists() {
        return Err("Quick Look did not render the icon".into());
    }
    for (name, px) in [
        ("16x16", 16),
        ("16x16@2x", 32),
        ("32x32", 32),
        ("32x32@2x", 64),
        ("128x128", 128),
        ("128x128@2x", 256),
        ("256x256", 256),
        ("256x256@2x", 512),
        ("512x512", 512),
        ("512x512@2x", 1024),
    ] {
        let dst = set.join(format!("icon_{name}.png"));
        let px = px.to_string();
        run(
            "/usr/bin/sips",
            &["-z", &px, &px, path_str(&master)?, "--out", path_str(&dst)?],
        )?;
    }
    run(
        "/usr/bin/iconutil",
        &["-c", "icns", path_str(&set)?, "-o", path_str(&icns)?],
    )?;
    Ok(icns)
}

fn info_plist(icon: bool) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let icon = if icon {
        "\t<key>CFBundleIconFile</key>\n\t<string>AppIcon</string>\n"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>Mica</string>
	<key>CFBundleExecutable</key>
	<string>mica</string>
{icon}	<key>CFBundleIdentifier</key>
	<string>{BUNDLE_ID}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Mica</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleURLTypes</key>
	<array>
		<dict>
			<key>CFBundleURLName</key>
			<string>{BUNDLE_ID}.url</string>
			<key>CFBundleURLSchemes</key>
			<array>
				<string>mica</string>
			</array>
		</dict>
	</array>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.entertainment</string>
	<key>LSEnvironment</key>
	<dict>
		<key>MallocSpaceEfficient</key>
		<string>1</string>
	</dict>
	<key>LSMinimumSystemVersion</key>
	<string>{MIN_MACOS}</string>
	<key>NSUserActivityTypes</key>
	<array>
		<string>NSUserActivityTypeBrowsingWeb</string>
		<string>com.apple.corespotlightitem</string>
	</array>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_is_well_formed_and_complete() {
        for icon in [true, false] {
            let p = info_plist(icon);
            for k in [
                "CFBundleIdentifier</key>\n\t<string>app.mica.Mica",
                "CFBundleURLTypes</key>",
                "<string>mica</string>",
                "LSMinimumSystemVersion</key>\n\t<string>14.0",
                "MallocSpaceEfficient</key>\n\t\t<string>1",
                "NSPrincipalClass</key>\n\t<string>NSApplication",
                "NSHighResolutionCapable</key>\n\t<true/>",
                "NSUserActivityTypeBrowsingWeb</string>",
                "CFBundleExecutable</key>\n\t<string>mica",
            ] {
                assert!(p.contains(k), "{k}");
            }
            assert_eq!(p.contains("CFBundleIconFile"), icon);
            assert_eq!(p.matches("<key>").count(), p.matches("</key>").count());
        }
    }
}
