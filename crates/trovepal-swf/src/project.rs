//! Compile only on an explicit project export, before publishing the directory.
use super::{err, Result};
use std::{env, fs, path::Path, process::Command};

macro_rules! tool {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../../../third_party/trove-swfdec/tools/", $name)).as_slice(),
        )
    };
}

pub(super) fn compile(
    root: &Path,
    original: &[u8],
    animate: Option<&Path>,
    edited: Option<&Path>,
) -> Result<()> {
    let animate = animate
        .map(|p| p.as_os_str().to_owned())
        .or_else(|| env::var_os("SWF_ANIMATE"))
        .filter(|value| !value.is_empty())
        .ok_or("Set SWF_ANIMATE to the Animate installation directory")?;
    // Keep the compiler, temporary input SWF and executable scripts out of
    // the user-selected folder. Never load a script from the exported movie.
    let work = tempfile::Builder::new()
        .prefix("swf-build-")
        .tempdir()
        .map_err(err)?;
    for (name, bytes) in [
        tool!("verify_compc.py"),
        tool!("verify_doabc.py"),
        tool!("verify_project.py"),
        tool!("LinkAvm2.java"),
    ] {
        fs::write(work.path().join(name), bytes).map_err(err)?;
    }
    let stage = tempfile::tempdir_in(root.parent().ok_or("No staging parent")?).map_err(err)?;
    let build = stage.path().join("build");
    let mut cmd = Command::new(env::var_os("SWF_PYTHON").unwrap_or_else(|| "python".into()));
    cmd.args(["-E", "-s", "-B", "-X", "utf8"]);
    if let Some(path) = edited {
        let script = work.path().join("writeback.py");
        fs::write(&script, include_bytes!("writeback.py")).map_err(err)?;
        cmd.arg(script).arg(path);
    } else {
        cmd.arg(work.path().join("verify_project.py"));
    }
    cmd.arg(root).arg(&build).arg("--animate").arg(animate);
    if let Some(value) = env::var_os("SWF_PROVIDERS") {
        for path in env::split_paths(&value).filter(|p| !p.as_os_str().is_empty()) {
            cmd.arg("--provider").arg(path);
        }
    }
    for (key, flag) in [
        ("SWF_FLEX_SDK", "--flex-sdk"),
        ("SWF_LOCALE", "--locale"),
        ("SWF_AIRGLOBAL", "--airglobal"),
        ("SWF_AIR_PLAYER", "--air-player"),
    ] {
        if let Some(value) = env::var_os(key).filter(|s| !s.is_empty()) {
            cmd.arg(flag).arg(value);
        }
    }
    if let Some(cp) = env::var_os("SWF_FFDEC_CLASSPATH").filter(|s| !s.is_empty()) {
        let snapshot = work.path().join("input.swf");
        fs::write(&snapshot, original).map_err(err)?;
        cmd.arg("--link-avm2")
            .arg(cp)
            .arg("--original-swf")
            .arg(snapshot);
        if env::var("SWF_ALLOW_LATE_BINDING").as_deref() == Ok("1") {
            cmd.arg("--allow-late-binding");
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let result = cmd.output().map_err(|e| format!("SWF_PYTHON: {e}"))?;
    if !result.status.success() {
        let log = String::from_utf8_lossy(&result.stderr);
        return Err(format!(
            "Compc {}: {}",
            result.status,
            log.chars().take(3000).collect::<String>()
        ));
    }
    let manifest = build.join("build.json");
    let mut reports: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(&manifest).map_err(err)?).map_err(err)?;
    if reports.is_empty() {
        return Err("Empty compiler report".into());
    }
    for report in &mut reports {
        // The input snapshot is private to this invocation. The exporter
        // records the movie name in doabc.json instead of a stale temp path.
        if report["originalSwf"].is_string() {
            report["originalSwf"] = serde_json::Value::Null;
            report["verifiedAgainstOpenedMovie"] = true.into();
        }
    }
    fs::write(manifest, serde_json::to_vec_pretty(&reports).map_err(err)?).map_err(err)?;
    fs::rename(build, root.join("build")).map_err(err)
}
