#![forbid(unsafe_code)]

use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn test_app_id_is_valid_reverse_dns() {
    let segments: Vec<&str> = netwerk::APP_ID.split('.').collect();
    assert!(
        segments.len() >= 3,
        "APP_ID `{}` must have at least 3 reverse-DNS segments",
        netwerk::APP_ID
    );
    assert!(
        segments
            .iter()
            .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')),
        "APP_ID `{}` contains invalid D-Bus/Flatpak characters",
        netwerk::APP_ID
    );
    assert_eq!(netwerk::APP_ID, "io.github.nnoidea.Netwerk");
}

#[test]
fn test_flatpak_manifest_enforces_minimal_sandbox() -> TestResult {
    let manifest_path = repo_root()
        .join("packaging/flatpak")
        .join(format!("{}.json", netwerk::APP_ID));
    let raw = std::fs::read_to_string(&manifest_path)?;
    let manifest: serde_json::Value = serde_json::from_str(&raw)?;

    assert_eq!(manifest.get("app-id").and_then(|v| v.as_str()), Some(netwerk::APP_ID));
    assert_eq!(
        manifest.get("runtime").and_then(|v| v.as_str()),
        Some("org.gnome.Platform")
    );
    assert_eq!(manifest.get("sdk").and_then(|v| v.as_str()), Some("org.gnome.Sdk"));
    assert_eq!(manifest.get("command").and_then(|v| v.as_str()), Some("netwerk"));

    let runtime_ver: u32 = manifest
        .get("runtime-version")
        .and_then(|v| v.as_str())
        .ok_or("missing runtime-version")?
        .parse()?;
    assert!(runtime_ver >= 47, "runtime-version must provide libadwaita >= 1.6");

    let finish_args: Vec<&str> = manifest
        .get("finish-args")
        .and_then(|v| v.as_array())
        .ok_or("missing finish-args array")?
        .iter()
        .filter_map(|v| v.as_str())
        .collect();

    for required in [
        "--socket=wayland",
        "--env=GDK_BACKEND=wayland",
        "--unset-env=GSK_RENDERER",
        "--device=dri",
        "--system-talk-name=org.freedesktop.NetworkManager",
    ] {
        assert!(
            finish_args.contains(&required),
            "finish-args must include required permission `{required}`"
        );
    }

    for forbidden in [
        "--share=network",
        "--socket=system-bus",
        "--socket=session-bus",
        "--socket=x11",
        "--socket=fallback-x11",
        "--filesystem=home",
        "--filesystem=host",
        "--filesystem=xdg-config",
        "--filesystem=xdg-data",
        "--device=all",
        "--allow=devel",
    ] {
        assert!(
            !finish_args.contains(&forbidden),
            "finish-args must NOT grant overbroad permission `{forbidden}`"
        );
    }

    assert!(
        finish_args.iter().all(|arg| !arg.to_ascii_lowercase().contains("x11")),
        "Strict Wayland sandbox must not grant any X11 permissions: {finish_args:?}"
    );

    Ok(())
}

#[test]
fn test_flatpak_desktop_metainfo_and_icon_match_app_id() -> TestResult {
    let desktop_path = repo_root().join("data").join(format!("{}.desktop", netwerk::APP_ID));
    let desktop = std::fs::read_to_string(&desktop_path)?;
    assert!(desktop.starts_with("[Desktop Entry]\n"));
    assert!(desktop.lines().any(|line| line == "Exec=netwerk"));
    assert!(desktop.lines().any(|line| line == format!("Icon={}", netwerk::APP_ID)));
    assert!(
        desktop
            .lines()
            .any(|line| line == format!("StartupWMClass={}", netwerk::APP_ID)),
        "desktop entry must declare StartupWMClass={} for taskbar/WM matching",
        netwerk::APP_ID
    );

    let metainfo_path = repo_root()
        .join("data")
        .join(format!("{}.metainfo.xml", netwerk::APP_ID));
    let metainfo = std::fs::read_to_string(&metainfo_path)?;
    assert!(metainfo.contains(&format!("<id>{}</id>", netwerk::APP_ID)));
    assert!(metainfo.contains(&format!(
        "<launchable type=\"desktop-id\">{}.desktop</launchable>",
        netwerk::APP_ID
    )));

    let icon_path = repo_root()
        .join("data/icons/hicolor/scalable/apps")
        .join(format!("{}.svg", netwerk::APP_ID));
    let svg = std::fs::read_to_string(&icon_path)?;
    assert!(svg.contains("<svg") && svg.contains("</svg>"));

    Ok(())
}

fn count_svg_elements(svg: &str, tag: &str) -> usize {
    svg.split('<')
        .skip(1)
        .filter(|seg| {
            seg.strip_prefix(tag)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/'))
        })
        .count()
}

fn extract_attr_values<'a>(svg: &'a str, attr: &str) -> Vec<&'a str> {
    let prefix = format!("{attr}=\"");
    svg.match_indices(&prefix)
        .filter(|&(idx, _)| idx > 0 && svg.as_bytes()[idx - 1].is_ascii_whitespace())
        .filter_map(|(idx, _)| {
            let rest = &svg[idx + prefix.len()..];
            rest.split('"').next()
        })
        .collect()
}

#[test]
fn test_flatpak_app_icon_is_gnome_wireless_hub_svg() -> TestResult {
    let icon_path = repo_root()
        .join("data/icons/hicolor/scalable/apps")
        .join(format!("{}.svg", netwerk::APP_ID));
    let svg = std::fs::read_to_string(&icon_path)?;

    assert!(svg.contains("viewBox=\"0 0 128 128\""), "icon must use 128x128 viewBox");

    for grad_id in [
        "chassis-lip",
        "chassis-front",
        "deck-top",
        "wave-outer",
        "wave-mid",
        "wave-inner",
        "dome-glow",
    ] {
        assert!(
            svg.contains(&format!("id=\"{grad_id}\"")),
            "expected GNOME gradient `{grad_id}` in app icon"
        );
    }

    assert_eq!(count_svg_elements(&svg, "linearGradient"), 7);
    assert_eq!(count_svg_elements(&svg, "path"), 11);
    assert_eq!(count_svg_elements(&svg, "ellipse"), 3);

    let strokes = extract_attr_values(&svg, "stroke");
    for expected in ["#1a5fb4", "#14738a", "#26a269"] {
        assert!(
            strokes.contains(&expected),
            "expected 3D extruded wave color `{expected}` in stroke attributes: {strokes:?}"
        );
    }

    Ok(())
}

#[test]
fn test_flatpak_bundle_script_uses_manifest_source_of_truth() -> TestResult {
    let script_path = repo_root().join("packaging/flatpak/build-bundle.sh");
    let script = std::fs::read_to_string(&script_path)?;
    assert!(script.contains(&format!("{}.json", netwerk::APP_ID)));
    assert!(script.contains("flatpak build-init"));
    assert!(script.contains("flatpak build-finish"));
    assert!(script.contains("flatpak build-export"));
    assert!(script.contains("flatpak build-bundle"));
    assert!(
        script.contains("--runtime-repo=")
            && script.contains("https://dl.flathub.org/repo/flathub.flatpakrepo"),
        "build-bundle.sh must embed --runtime-repo so users can install from GitHub Releases without manually adding Flathub"
    );
    assert!(
        script.contains("stable") && script.contains("--repo-url") && script.contains("--gpg-keys"),
        "build-bundle.sh must export stable branch and support --repo-url/--gpg-keys for auto-updates"
    );
    Ok(())
}

#[test]
fn test_makefile_enforces_flatpak_only_install_and_run() -> TestResult {
    assert!(
        !repo_root().join("data/gnomenet.desktop").exists() && !repo_root().join("data/netwerk.desktop").exists(),
        "legacy host desktop files must not exist"
    );

    let makefile = std::fs::read_to_string(repo_root().join("Makefile"))?;

    assert!(
        makefile.contains("flatpak install"),
        "Makefile install target must install exclusively via Flatpak"
    );
    assert!(
        makefile.contains("flatpak run"),
        "Makefile run target must launch inside the Flatpak sandbox"
    );
    assert!(
        makefile.contains("flatpak uninstall"),
        "Makefile uninstall target must uninstall the Flatpak app"
    );
    assert!(
        !makefile.contains("cargo run --release"),
        "Makefile must not launch unsandboxed host binary directly"
    );
    assert!(
        !makefile.contains("RELEASE_BIN") && !makefile.contains("APPLICATIONS_DIR"),
        "Makefile must not install direct host desktop entries or binaries"
    );
    assert!(
        makefile.contains("cargo update --workspace --offline"),
        "Makefile install target must sync workspace version in Cargo.lock offline before building"
    );

    for legacy in [
        "gnomenet",
        "//master",
        "DATADIR",
        "update-desktop-database",
        "gtk4-update-icon-cache",
        "flatpak-bundle",
        "flatpak-install",
        "flatpak-run",
        "flatpak-uninstall",
    ] {
        assert!(
            !makefile.contains(legacy),
            "Makefile must not contain legacy artifact or alias `{legacy}`"
        );
    }

    Ok(())
}

#[test]
fn test_flatpak_app_icon_ends_cleanly_at_closing_svg_tag() -> TestResult {
    let icon_path = repo_root()
        .join("data/icons/hicolor/scalable/apps")
        .join(format!("{}.svg", netwerk::APP_ID));
    let svg = std::fs::read_to_string(&icon_path)?;
    let trimmed = svg.trim();

    assert!(
        trimmed.starts_with("<?xml") || trimmed.starts_with("<svg"),
        "SVG icon must begin with XML declaration or <svg>"
    );
    assert!(
        trimmed.ends_with("</svg>"),
        "SVG icon must end cleanly with </svg> (no trailing characters after </svg>)"
    );

    Ok(())
}

#[test]
fn test_project_license_is_consistent_agplv3() -> TestResult {
    let license_text = std::fs::read_to_string(repo_root().join("LICENSE"))?;
    assert!(
        license_text.contains("GNU AFFERO GENERAL PUBLIC LICENSE")
            && license_text.contains("Version 3, 19 November 2007"),
        "LICENSE must contain the full GNU AGPLv3 text"
    );

    let cargo_toml = std::fs::read_to_string(repo_root().join("Cargo.toml"))?;
    assert!(
        cargo_toml
            .lines()
            .any(|line| line.trim() == "license = \"AGPL-3.0-or-later\""),
        "Cargo.toml must declare license = \"AGPL-3.0-or-later\""
    );

    let metainfo = std::fs::read_to_string(
        repo_root()
            .join("data")
            .join(format!("{}.metainfo.xml", netwerk::APP_ID)),
    )?;
    assert!(
        metainfo.contains("<project_license>AGPL-3.0-or-later</project_license>"),
        "metainfo.xml must declare <project_license>AGPL-3.0-or-later</project_license>"
    );

    let readme = std::fs::read_to_string(repo_root().join("README.md"))?;
    assert!(
        readme.contains("AGPL-3.0-or-later") && readme.contains("(LICENSE)"),
        "README.md must document AGPL-3.0-or-later and link LICENSE"
    );

    Ok(())
}

#[test]
fn test_github_workflows_build_flatpak_releases_and_run_checks() -> TestResult {
    let workflows_dir = repo_root().join(".github/workflows");
    let ci_yml = std::fs::read_to_string(workflows_dir.join("ci.yml"))?;

    for legacy in ["main.yml", "dev.yml", "other.yml"] {
        assert!(
            !workflows_dir.join(legacy).exists(),
            "legacy split workflow `{legacy}` should be consolidated into ci.yml"
        );
    }

    assert!(
        ci_yml.contains("push:") && ci_yml.contains("pull_request:"),
        "ci.yml must trigger on pushes and pull requests"
    );
    assert!(
        ci_yml.contains("cargo fmt --all -- --check")
            && ci_yml.contains("cargo clippy --all-targets --all-features --locked -- -D warnings")
            && ci_yml.contains("xvfb-run")
            && ci_yml.contains("cargo test --all-targets --all-features --locked")
            && ci_yml.contains("python3 -m unittest discover -s scripts -v"),
        "ci.yml must enforce formatting, strict clippy, xvfb Rust tests, and script tests"
    );
    assert!(
        ci_yml.contains("gh release view")
            && (ci_yml.contains("make build") || ci_yml.contains("build-bundle.sh"))
            && ci_yml.contains(".flatpak")
            && ci_yml.contains("scripts/extract_changelog.py")
            && ci_yml.contains("CHANGELOG.md")
            && ci_yml.contains("gh release create"),
        "ci.yml must check existing releases for Cargo.toml version, build the .flatpak bundle, extract release notes from CHANGELOG.md, and create a GitHub release"
    );
    assert!(
        !ci_yml.contains("generate_changelog.py"),
        "ci.yml must not use commit-based generate_changelog.py"
    );
    assert!(
        !ci_yml.contains("--prerelease"),
        "ci.yml releases must not be marked as prereleases"
    );
    assert!(
        !ci_yml.contains("gh-pages") && !ci_yml.contains("FLATPAK_GPG_PRIVATE_KEY"),
        "ci.yml should publish .flatpak releases directly without gh-pages/GPG complexity"
    );

    // Strictly Flatpak-only: forbid non-Flatpak Linux host packages in CI workflows.
    for forbidden in ["cargo-deb", "cargo-generate-rpm", ".deb", ".rpm", "copr"] {
        assert!(
            !ci_yml.contains(forbidden),
            "ci.yml must not package or upload non-Flatpak target `{forbidden}`"
        );
    }

    // Supply-chain hygiene: permit only first-party GitHub `actions/*` actions in ci.yml.
    for line in ci_yml.lines() {
        if let Some((_, action)) = line.trim().split_once("uses:") {
            let action = action.trim();
            assert!(
                action.starts_with("actions/"),
                "ci.yml must use only first-party `actions/*` GitHub actions, found `{action}`"
            );
        }
    }

    for script in ["scripts/extract_changelog.py", "scripts/test_extract_changelog.py"] {
        assert!(repo_root().join(script).is_file(), "{script} must exist");
    }
    for removed in [
        "scripts/flatpak_repo.py",
        "scripts/test_flatpak_repo.py",
        "scripts/generate_changelog.py",
        "scripts/test_generate_changelog.py",
    ] {
        assert!(
            !repo_root().join(removed).exists(),
            "{removed} should be removed when publishing release notes from CHANGELOG.md"
        );
    }

    Ok(())
}

#[test]
fn test_changelog_contains_current_cargo_version() -> TestResult {
    let cargo_toml = std::fs::read_to_string(repo_root().join("Cargo.toml"))?;
    let version = cargo_toml
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("version = \"")
                .and_then(|rest| rest.strip_suffix('"'))
        })
        .ok_or("Cargo.toml must declare a package version")?;

    let changelog = std::fs::read_to_string(repo_root().join("CHANGELOG.md"))?;
    let heading_patterns = [
        format!("## [{version}]"),
        format!("## {version}"),
        format!("## v{version}"),
    ];
    let mut lines = changelog.lines();
    let found_heading = lines.any(|line| {
        let trimmed = line.trim();
        heading_patterns.iter().any(|prefix| {
            trimmed == prefix
                || trimmed
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        })
    });
    assert!(
        found_heading,
        "CHANGELOG.md must contain a `## [{version}]` section matching Cargo.toml"
    );

    let has_body = lines
        .take_while(|line| !line.trim_start().starts_with("## "))
        .any(|line| !line.trim().is_empty());
    assert!(
        has_body,
        "CHANGELOG.md section for `{version}` must contain at least one non-empty line"
    );

    Ok(())
}
