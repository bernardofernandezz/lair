//! `lair update`: swaps this binary for the one in the latest GitHub release.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::net;

const REPO: &str = "https://github.com/bernardofernandezz/lair";

/// The release asset to install here; the names match release.yml. On x86_64 Linux and Windows the
/// build follows the machine, as the installers do: see [`variant`].
fn asset() -> Result<String> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Ok("lair-macos-arm64".into());
    }
    if cfg!(all(target_os = "linux", target_arch = "aarch64", not(feature = "cuda"), not(feature = "vulkan"))) {
        return Ok("lair-linux-arm64-cpu".into());
    }
    let built = if cfg!(feature = "cuda") {
        "cuda"
    } else if cfg!(feature = "vulkan") {
        "vulkan"
    } else {
        "cpu"
    };
    let asked = std::env::var("LAIR_VARIANT").ok();
    let nvidia = || Command::new("nvidia-smi").arg("-L").output().is_ok_and(|o| o.status.success());
    let os = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows"
    } else {
        bail!("there's no prebuilt release for this build; update it from source ({REPO}#build-from-source)")
    };
    Ok(format!("lair-{os}-x86_64-{}", variant(asked.as_deref(), nvidia, built)?))
}

/// `LAIR_VARIANT` when set; else CUDA where an NVIDIA driver answers, else the build this one is, with
/// a CUDA build that lost its driver moving to Vulkan.
fn variant<'a>(asked: Option<&'a str>, nvidia: impl FnOnce() -> bool, built: &'a str) -> Result<&'a str> {
    match asked.filter(|v| !v.is_empty()) {
        Some(v @ ("cuda" | "vulkan" | "cpu")) => Ok(v),
        Some(v) => bail!("LAIR_VARIANT={v} isn't a build; use cuda, vulkan or cpu"),
        None if nvidia() => Ok("cuda"),
        None if built == "cuda" => Ok("vulkan"),
        None => Ok(built),
    }
}

pub async fn run() -> Result<()> {
    let asset = asset()?;
    let http = net::download_client();
    // /releases/latest redirects to /releases/tag/<tag>, with no API token or rate limit involved.
    crate::egress::request(crate::egress::Kind::Update);
    let resp = http.head(format!("{REPO}/releases/latest")).send().await?.error_for_status()?;
    let tag = resp.url().path_segments().and_then(|mut s| s.next_back()).unwrap_or_default().to_owned();
    if !tag.starts_with('v') {
        bail!("couldn't find the latest release at {REPO}/releases");
    }
    let current = concat!("v", env!("CARGO_PKG_VERSION"));
    if !is_newer(&tag, current) {
        println!("lair {current} is up to date (latest release: {tag})");
        return Ok(());
    }

    let exe = std::env::current_exe()?;
    // Through symlinks to the real file. Not on Windows, where canonical paths (`\\?\C:\...`) can't be a
    // working directory.
    let exe = if cfg!(windows) { exe } else { exe.canonicalize()? };
    // Swapping the file under brew would leave it believing the old version is installed.
    if exe.components().any(|c| c.as_os_str() == "Cellar") {
        bail!("this lair was installed with Homebrew; update it with `brew upgrade lair` ({tag} is out)");
    }
    let dir = exe.parent().context("the lair binary has no parent folder")?;
    // Next to the binary, so the final rename stays on one filesystem and replaces it atomically.
    let tmp = dir.join(".lair-update");
    println!("Updating lair {current} → {tag} ({asset})...");
    let result = install(&http, &format!("{REPO}/releases/download/{tag}"), &asset, &tmp, &exe).await;
    let _ = std::fs::remove_dir_all(&tmp);
    result.with_context(|| format!("couldn't update {}", exe.display()))?;
    println!("Updated {} to {tag}. Restart any running `lair serve` to use it.", exe.display());
    Ok(())
}

async fn install(http: &reqwest::Client, base: &str, asset: &str, tmp: &Path, exe: &Path) -> Result<()> {
    let file = format!("{asset}.tar.gz");
    crate::egress::request(crate::egress::Kind::Update);
    let sums = http.get(format!("{base}/SHA256SUMS")).send().await?.error_for_status();
    let sums = sums.context("this release has no SHA256SUMS, so the download can't be verified")?.text().await?;
    let expected = checksum_for(&sums, &file).with_context(|| format!("SHA256SUMS doesn't list {file}"))?;
    let url = format!("{base}/{file}");
    crate::egress::request(crate::egress::Kind::Update);
    let body = http.get(&url).send().await?.error_for_status()?.bytes().await?;
    crate::egress::received(crate::egress::Kind::Update, body.len());
    if format!("{:x}", Sha256::digest(&body)) != expected {
        bail!("{file} doesn't match its checksum; the download is corrupted or was tampered with");
    }
    std::fs::create_dir_all(tmp)?;
    let archive = tmp.join("lair.tar.gz");
    std::fs::write(&archive, &body)?;
    // By its name from inside the folder: GNU tar reads the `C:` of a Windows path as a remote host.
    if !Command::new("tar").args(["-xzf", "lair.tar.gz"]).current_dir(tmp).status()?.success() {
        bail!("tar couldn't unpack {url}");
    }
    let new = tmp.join(format!("lair{}", std::env::consts::EXE_SUFFIX));
    // Run it once before swapping, so a binary that can't start here (e.g. too old a glibc) never replaces a working one.
    let ok = Command::new(&new).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        bail!("the downloaded binary doesn't run on this machine");
    }
    // What comes with the binary (the CUDA DLLs on Windows) goes next to it first.
    let dir = exe.parent().context("the lair binary has no parent folder")?;
    for entry in std::fs::read_dir(tmp)? {
        let path = entry?.path();
        if path != archive && path != new && path.is_file() {
            replace(&path, &dir.join(path.file_name().unwrap_or_default()))?;
        }
    }
    replace(&new, exe)
}

/// Moves `new` onto `dest`. Windows won't replace a file in use (the running lair.exe, the DLLs it
/// loaded), but lets it be renamed out of the way.
fn replace(new: &Path, dest: &Path) -> Result<()> {
    if cfg!(windows) && dest.exists() {
        let mut old = dest.file_name().unwrap_or_default().to_owned();
        old.push(".old");
        let old = dest.with_file_name(old);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(dest, &old)?;
    }
    std::fs::rename(new, dest)?;
    Ok(())
}

/// Whether release `tag` is a later version than `current` (both `vX.Y.Z`), so a newer local build is never
/// "updated" back to an older release. A prerelease (`-rc1`) comes before the release of the same numbers.
fn is_newer(tag: &str, current: &str) -> bool {
    // The numbers, then whether it is a release: `false < true`, so `1.2.0-rc1 < 1.2.0`.
    let version = |v: &str| -> (Vec<u64>, bool) {
        let v = v.trim_start_matches('v');
        let (numbers, pre) = v.split_once('-').map_or((v, false), |(n, _)| (n, true));
        (numbers.split('.').map(|n| n.parse().unwrap_or(0)).collect(), !pre)
    };
    version(tag) > version(current)
}

/// The hash `sha256sum` printed for `file`: lines read `<hex>  <name>` (or `<hex> *<name>` in binary mode).
fn checksum_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_later_versions_are_updates() {
        assert!(is_newer("v1.1.0", "v1.0.0"));
        assert!(is_newer("v1.10.0", "v1.9.0"), "numeric, not string, order");
        assert!(!is_newer("v1.0.0", "v1.0.0"));
        assert!(!is_newer("v1.0.0", "v1.1.0"), "a newer local build isn't downgraded");
        assert!(is_newer("v2.0.0-rc1", "v1.0.0"));
        assert!(is_newer("v1.2.0", "v1.2.0-rc1"), "a release follows its own prerelease");
        assert!(!is_newer("v1.2.0-rc1", "v1.2.0"));
    }

    #[test]
    fn the_build_follows_the_nvidia_driver_unless_lair_variant_says_otherwise() {
        let unasked = |nvidia: bool, built| variant(None, || nvidia, built).unwrap();
        assert_eq!(unasked(true, "vulkan"), "cuda");
        assert_eq!(unasked(true, "cpu"), "cuda");
        assert_eq!(unasked(false, "cpu"), "cpu", "a CPU build stays one: the machine may have no GPU driver");
        assert_eq!(unasked(false, "vulkan"), "vulkan");
        assert_eq!(unasked(false, "cuda"), "vulkan", "the NVIDIA driver is gone");
        let asked = |v| variant(Some(v), || panic!("not asked when LAIR_VARIANT is set"), "vulkan");
        assert_eq!(asked("cpu").unwrap(), "cpu");
        assert!(asked("metal").is_err());
        assert_eq!(variant(Some(""), || true, "cpu").unwrap(), "cuda", "empty is unset");
    }

    #[test]
    fn checksums_are_found_by_exact_file_name() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!("{a}  lair-linux-x86_64-cpu.tar.gz\n{b} *lair-macos-arm64.tar.gz\nnot a line\n");
        assert_eq!(checksum_for(&sums, "lair-linux-x86_64-cpu.tar.gz"), Some(a));
        assert_eq!(checksum_for(&sums, "lair-macos-arm64.tar.gz"), Some("b".repeat(64)));
        assert_eq!(checksum_for(&sums, "lair-linux-x86_64-vulkan.tar.gz"), None);
        assert_eq!(checksum_for(&sums, "lair-windows-x86_64-cpu.tar.gz"), None, "another system's build");
        assert_eq!(checksum_for(&sums, "cpu.tar.gz"), None, "a suffix is not a match");
        assert_eq!(checksum_for("abc  x.tar.gz", "x.tar.gz"), None, "a short hash is malformed");
    }
}
