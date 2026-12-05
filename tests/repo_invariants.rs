//! Executable repository & architecture invariants.
//!
//! Replaces unstructured agent prose (`AGENTS.md` / `lessons-learned.md` / skills) with
//! fast, deterministic checks enforced automatically by `cargo test --workspace --locked`
//! and CI. Every failure message names the exact file and remediation.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("failed to read {}: {e}", p.display()))
}

fn rust_files_under(rel: &str) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![repo_root().join(rel)];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let text = fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
                out.push((path, text));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn strip_line_comment(line: &str) -> &str {
    line.split("//").next().unwrap_or("")
}

fn toml_section<'a>(toml: &'a str, header: &str) -> Vec<&'a str> {
    let mut in_section = false;
    let mut lines = Vec::new();
    for raw in toml.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == header;
            continue;
        }
        if in_section {
            lines.push(line);
        }
    }
    lines
}

fn check_core_cargo_toml(core_toml: &str) -> Result<(), String> {
    const FORBIDDEN_CORE_DEPS: &[&str] = &[
        "egui",
        "eframe",
        "glow",
        "image",
        "lofty",
        "rfd",
        "souvlaki",
        "raw-window-handle",
        "ureq",
        "rustls",
        "ring",
        "tokio",
        "ytmapi-rs",
    ];
    let mut in_deps = false;
    for raw in core_toml.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_deps = line.contains("dependencies");
            continue;
        }
        if !in_deps {
            continue;
        }
        let dep_name = line.split('=').next().unwrap_or("").trim();
        if FORBIDDEN_CORE_DEPS.contains(&dep_name) {
            return Err(format!(
                "Forbidden dependency `{dep_name}` in crates/nhip-core/Cargo.toml. \
                 Keep nhip-core free of UI/windowing/duplicate HTTP/Tokio crates; UI deps belong in root Cargo.toml."
            ));
        }
        if dep_name == "symphonia" {
            if !line.contains("default-features = false") || line.contains("\"all\"") {
                return Err(
                    "symphonia in crates/nhip-core/Cargo.toml must set `default-features = false` \
                     with explicit codec features (never `features = [\"all\"]`)."
                        .into(),
                );
            }
        }
    }
    Ok(())
}

fn check_root_cargo_and_lock(root_toml: &str, lock: &str) -> Result<(), String> {
    // Single HTTP/TLS stack: reqwest with native-tls + blocking, zero ureq/rustls/ring/ytmapi-rs.
    let ws_deps = toml_section(root_toml, "[workspace.dependencies]");
    let reqwest_line = ws_deps
        .iter()
        .find(|l| l.starts_with("reqwest"))
        .ok_or("root Cargo.toml [workspace.dependencies] must define `reqwest`")?;
    if !reqwest_line.contains("default-features = false")
        || !reqwest_line.contains("native-tls")
        || !reqwest_line.contains("blocking")
    {
        return Err(
            "reqwest in [workspace.dependencies] must use `default-features = false, features = [\"native-tls\", \"blocking\"]`."
                .into(),
        );
    }

    for forbidden in ["ureq", "rustls", "ring", "ytmapi-rs"] {
        let needle = format!("name = \"{forbidden}\"");
        if lock.lines().any(|l| l.trim() == needle) {
            return Err(format!(
                "Forbidden crate `{forbidden}` found in Cargo.lock. \
                 Use workspace `reqwest` (native-tls, blocking) as the sole HTTP/TLS stack."
            ));
        }
    }

    // Build-speed & smooth dev audio hygiene.
    let wildcard_prof = toml_section(root_toml, "[profile.dev.package.\"*\"]");
    if !wildcard_prof.iter().any(|l| l.replace(' ', "") == "debug=0") {
        return Err(
            "root Cargo.toml [profile.dev.package.\"*\"] must keep `debug = 0` to prevent PDB/link bloat."
                .into(),
        );
    }
    for hot_crate in ["symphonia", "timestretch", "cpal", "image"] {
        let hdr = format!("[profile.dev.package.{hot_crate}]");
        let sec = toml_section(root_toml, &hdr);
        if !sec.iter().any(|l| l.replace(' ', "") == "opt-level=3") {
            return Err(format!(
                "root Cargo.toml {hdr} must keep `opt-level = 3` so local dev playback and art decode stay glitch-free."
            ));
        }
    }
    Ok(())
}

fn check_cargo_config(config_toml: &str) -> Result<(), String> {
    let win = toml_section(config_toml, "[target.x86_64-pc-windows-msvc]");
    let has_lld = win.iter().any(|l| l.contains("rust-lld.exe"));
    let has_flavor = win.iter().any(|l| l.contains("linker-flavor=lld-link"));
    if !has_lld || !has_flavor {
        return Err(
            ".cargo/config.toml [target.x86_64-pc-windows-msvc] must keep `linker = \"rust-lld.exe\"` \
             and `-C linker-flavor=lld-link`."
                .into(),
        );
    }
    Ok(())
}

fn check_headless_egui_tests_clear_textures_delta(path: &Path, src: &str) -> Result<(), String> {
    let mut in_cfg_test = false;
    let mut run_ui_calls = 0usize;
    let mut delta_clears = 0usize;
    for line in src.lines() {
        let code = strip_line_comment(line);
        if code.contains("#[cfg(test)]") {
            in_cfg_test = true;
        }
        if in_cfg_test {
            if code.contains(".run_ui(") {
                run_ui_calls += 1;
            }
            if code.contains("textures_delta.clear()") {
                delta_clears += 1;
            }
        }
    }
    if run_ui_calls > delta_clears {
        return Err(format!(
            "{}: found {run_ui_calls} `.run_ui(...)` call(s) in `#[cfg(test)]` but only {delta_clears} \
             `textures_delta.clear()` call(s). Always clear `output.textures_delta.clear()` in headless \
             egui tests so epaint does not panic when dropping unconsumed texture deltas.",
            path.display()
        ));
    }
    Ok(())
}

fn check_no_real_engine_start_in_tests(path: &Path, src: &str) -> Result<(), String> {
    let mut in_cfg_test = false;
    for (idx, line) in src.lines().enumerate() {
        let code = strip_line_comment(line);
        if code.contains("#[cfg(test)]") {
            in_cfg_test = true;
        }
        if in_cfg_test && code.contains("Engine::start(") {
            return Err(format!(
                "{}:{}: downstream tests must call `Engine::start_silent(...)` instead of `Engine::start(...)` \
                 so parallel test runs never open real audio hardware.",
                path.display(),
                idx + 1
            ));
        }
    }
    Ok(())
}

fn check_popup_toggle_safety(path: &Path, src: &str) -> Result<(), String> {
    let has_from_toggle = src
        .lines()
        .any(|l| strip_line_comment(l).contains("Popup::from_toggle_button_response"));
    let has_manual_toggle = src
        .lines()
        .any(|l| strip_line_comment(l).contains("Popup::toggle_id"));
    if has_from_toggle && has_manual_toggle {
        return Err(format!(
            "{}: do not mix `Popup::from_toggle_button_response` with manual `Popup::toggle_id` \
             (causes same-frame double-toggle open->closed).",
            path.display()
        ));
    }
    let uses_row_popup_helper = src.lines().any(|l| {
        let c = strip_line_comment(l);
        c.contains("track_popup_with_id(") || c.contains("queue_track_popup_with_id(")
    });
    if uses_row_popup_helper
        && !src
            .lines()
            .any(|l| strip_line_comment(l).contains("Popup::is_id_open"))
    {
        return Err(format!(
            "{}: hover-only `...` row popups using `*_popup_with_id` must keep the trigger mounted \
             while `egui::Popup::is_id_open(ui.ctx(), popup_id)` is true.",
            path.display()
        ));
    }
    Ok(())
}

fn check_output_frag_pow_guards(frag: &str) -> Result<(), String> {
    for (idx, raw) in frag.lines().enumerate() {
        let code = strip_line_comment(raw);
        let mut rest = code;
        while let Some(pos) = rest.find("pow(") {
            let after = &rest[pos + 4..];
            let trimmed = after.trim_start();
            if !trimmed.starts_with("max(") && !trimmed.starts_with("clamp(") {
                return Err(format!(
                    "src/ui/backdrop/output.frag:{}: unclamped `pow(...)` produces NaNs on Intel/Mesa/macOS \
                     when album pixels are 0.0; clamp the base with `max(..., 1e-5)` or `clamp(..., 1e-5, ...)`.",
                    idx + 1
                ));
            }
            rest = after;
        }
    }
    Ok(())
}

fn check_gpu_renderer_safety(backdrop_rs: &str, lyrics_gpu_rs: &str) -> Result<(), String> {
    for (name, src) in [
        ("src/ui/backdrop.rs", backdrop_rs),
        ("src/ui/lyrics_gpu.rs", lyrics_gpu_rs),
    ] {
        if src.lines().any(|l| strip_line_comment(l).contains("thread_local!")) {
            return Err(format!(
                "{name}: do not retire OpenGL handles into `thread_local!` \
                 (background threads dropping `egui::Context` trigger TLS destructor SIGABRT); \
                 use a process-global `Mutex<Vec<RetiredRenderer>>` with a Drop-free handle struct."
            ));
        }
    }
    if lyrics_gpu_rs
        .lines()
        .any(|l| strip_line_comment(l).contains("RGBA16F"))
    {
        return Err(
            "src/ui/lyrics_gpu.rs: use `RGBA8` (not `RGBA16F`) for 8-bit glyph blur FBOs \
             to avoid Intel CCS fast-clear ghosting."
                .into(),
        );
    }
    for required in ["textureSize(u_atlas", "SCISSOR_BOX", "COLOR_WRITEMASK"] {
        if !lyrics_gpu_rs.contains(required) {
            return Err(format!(
                "src/ui/lyrics_gpu.rs: missing required OpenGL safety guard `{required}`."
            ));
        }
    }
    Ok(())
}

#[test]
fn nhip_core_has_zero_ui_and_duplicate_dependencies() {
    let core_toml = read("crates/nhip-core/Cargo.toml");
    check_core_cargo_toml(&core_toml).unwrap();
}

#[test]
fn workspace_preserves_single_http_stack_and_build_speed_hygiene() {
    let root_toml = read("Cargo.toml");
    let lock = read("Cargo.lock");
    let config = read(".cargo/config.toml");
    check_root_cargo_and_lock(&root_toml, &lock).unwrap();
    check_cargo_config(&config).unwrap();
}

#[test]
fn downstream_tests_and_sources_avoid_hardware_audio_and_hardcoded_scratch_paths() {
    for (path, src) in rust_files_under("src") {
        check_no_real_engine_start_in_tests(&path, &src).unwrap();
        check_headless_egui_tests_clear_textures_delta(&path, &src).unwrap();
    }
    for dir in ["src", "crates/nhip-core/src"] {
        for (path, src) in rust_files_under(dir) {
            for (idx, line) in src.lines().enumerate() {
                let code = strip_line_comment(line);
                if code.contains("../.scratch") || code.contains("/home/") {
                    panic!(
                        "{}:{}: avoid hardcoded scratch/home paths; use `std::env::temp_dir()` or `CARGO_MANIFEST_DIR`.",
                        path.display(),
                        idx + 1
                    );
                }
            }
        }
    }
}

#[test]
fn ui_popups_and_gpu_shaders_satisfy_safety_invariants() {
    for (path, src) in rust_files_under("src/ui") {
        check_popup_toggle_safety(&path, &src).unwrap();
    }
    check_output_frag_pow_guards(&read("src/ui/backdrop/output.frag")).unwrap();
    check_gpu_renderer_safety(&read("src/ui/backdrop.rs"), &read("src/ui/lyrics_gpu.rs")).unwrap();
}

#[test]
fn invariant_checkers_catch_real_historical_mistakes() {
    // LL-002: adding egui to nhip-core must fail.
    assert!(check_core_cargo_toml("[dependencies]\negui = \"0.37\"\n").is_err());
    // LL-003: re-adding ureq/rustls/ring to lockfile must fail.
    let valid_root = read("Cargo.toml");
    assert!(check_root_cargo_and_lock(&valid_root, "name = \"ureq\"\n").is_err());
    assert!(check_root_cargo_and_lock(&valid_root, "name = \"ring\"\n").is_err());
    // LL-011: removing debug = 0 on dev deps must fail.
    assert!(check_root_cargo_and_lock(
        &valid_root.replace("debug = 0", "debug = 2"),
        ""
    )
    .is_err());
    // LL-001: calling Engine::start in #[cfg(test)] must fail.
    assert!(check_no_real_engine_start_in_tests(
        Path::new("src/app.rs"),
        "#[cfg(test)]\nmod tests { fn t() { Engine::start(s, || {}); } }"
    )
    .is_err());
    // LL-032: mixing Popup::from_toggle_button_response with Popup::toggle_id must fail.
    assert!(check_popup_toggle_safety(
        Path::new("src/ui/settings.rs"),
        "egui::Popup::toggle_id(ctx, id); egui::Popup::from_toggle_button_response(&r);"
    )
    .is_err());
    // LL-045: unclamped pow() in output.frag and thread_local! in backdrop.rs must fail.
    assert!(check_output_frag_pow_guards("vec3 c = pow(color, vec3(1.2));").is_err());
    assert!(check_gpu_renderer_safety("thread_local! { static RETIRED: () = (); }", "").is_err());
    // LL-037: RGBA16F FBO in lyrics_gpu.rs must fail.
    assert!(check_gpu_renderer_safety("", "gl.tex_image_2d(..., glow::RGBA16F as i32, ...)").is_err());
    // Ablation recurring failure: headless egui `.run_ui(...)` without `textures_delta.clear()` must fail.
    assert!(check_headless_egui_tests_clear_textures_delta(
        Path::new("src/ui/settings.rs"),
        "#[cfg(test)]\nmod tests { fn t(ctx: &egui::Context) { let _ = ctx.run_ui(Default::default(), |_| {}); } }"
    )
    .is_err());
}
