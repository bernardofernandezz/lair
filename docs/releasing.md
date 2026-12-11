# Releasing lair

Maintainer runbook for cutting, verifying, signing, and distributing a release.

---

## 1. Pre-release checklist

1. Update `version` in `Cargo.toml` (and refresh `Cargo.lock` with `cargo check` if needed).
2. Move release notes from `## Unreleased` to `## <version>` in `CHANGELOG.md`, keeping an empty `## Unreleased` section at the top.
3. Commit your changes on `main` and run the preflight script:

```bash
./scripts/release-check.sh          # defaults to v<version from Cargo.toml>
# or explicitly:
./scripts/release-check.sh v1.0.0
```

`scripts/release-check.sh` checks, without tagging or pushing anything:
1. `Cargo.toml` version matches the tag.
2. `CHANGELOG.md` contains a `## <version>` heading.
3. Shell syntax across `install.sh` and `scripts/*.sh`.
4. `cargo fmt --check`.
5. `cargo clippy --all-targets -- -D warnings`.
6. `cargo test`.
7. `(cd web && bun run build && bun test)`.
8. Git working tree cleanliness and whether the tag already exists locally.

4. Push `main` and run the release workflow's dry run: **Actions → release → Run workflow** on `main`, or `gh workflow run release.yml --ref main`. It runs CI, every binary build and the Docker builds exactly as a tag would, but keeps each tarball as a workflow artifact (3 days) and releases, commits and pushes nothing. Tag only once every `binaries` job is green.

---

## 2. Tagging and publishing

Once preflight passes and `main` is pushed:

```bash
git tag -a v1.0.0 -m "Release v1.0.0"
git push origin v1.0.0
```

Pushing any `v*` tag triggers `.github/workflows/release.yml`, which automatically:

1. **Runs CI and tag validation:** executes `.github/workflows/ci.yml` and confirms `Cargo.toml` matches the tag.
2. **Creates a draft GitHub Release:** keeps `/releases/latest` untouched until every binary and `SHA256SUMS` is uploaded, so `install.sh`, `install.ps1`, and `lair update` never see an incomplete release.
3. **Builds prebuilt binaries across 8 targets:**
   - `lair-linux-x86_64-cpu.tar.gz` (Ubuntu 22.04 glibc baseline)
   - `lair-linux-x86_64-vulkan.tar.gz` (Ubuntu 24.04 + Vulkan)
   - `lair-linux-x86_64-cuda.tar.gz` (Ubuntu 22.04 + CUDA 12.8, runtime and cuBLAS linked statically; needs only the NVIDIA driver)
   - `lair-linux-arm64-cpu.tar.gz` (Ubuntu 22.04 arm64)
   - `lair-macos-arm64.tar.gz` (macOS 15 Apple Silicon Metal; signed & notarized if secrets are configured)
   - `lair-windows-x86_64-cpu.tar.gz` (Windows x86_64; Authenticode-signed if secrets are configured)
   - `lair-windows-x86_64-vulkan.tar.gz` (Windows x86_64 + Vulkan SDK; Authenticode-signed if secrets are configured)
   - `lair-windows-x86_64-cuda.tar.gz` (Windows x86_64 + CUDA 12.8; `lair.exe` plus `cudart64_12.dll`, `cublas64_12.dll`, `cublasLt64_12.dll`)
4. **Generates `SHA256SUMS` and packaging manifests:** repacks the Windows Vulkan build as `lair-windows-x86_64-vulkan.zip` (Winget opens no `.tar.gz`), hashes every archive into `SHA256SUMS`, then generates Scoop (`lair.json`, `lair-cpu.json`), Winget (`winget/*.yaml`), and AUR (`aur/PKGBUILD`) manifests and uploads them as `lair-packaging-manifests.tar.gz`.
5. **Attests SLSA build provenance:** runs `actions/attest-build-provenance@v4` over every `.tar.gz` and `.zip` artifact and `SHA256SUMS`.
6. **Publishes the release** (`--draft=false`).
7. **Updates Homebrew:** commits the regenerated `Formula/lair.rb` to `main` using `scripts/brew-formula.sh`.
8. **Submits the package-manager manifests:** `packages.yml` commits the Scoop bucket and, when their secrets are set, opens the Winget pull request and pushes `lair-bin` to the AUR (see section 5).
9. **Pushes Docker images:** publishes `ghcr.io/bernardofernandezz/lair:{cpu,cuda,vX.Y.Z-cpu,vX.Y.Z-cuda,latest}` (where `latest` points to `cuda`).

---

## 3. Verifying SLSA build provenance

Every release archive and `SHA256SUMS` receives a GitHub build provenance attestation tied to the tagged commit and workflow. Verify any downloaded asset with the [GitHub CLI](https://cli.github.com):

```bash
gh release download v1.0.0 --repo bernardofernandezz/lair \
  --pattern 'lair-linux-x86_64-vulkan.tar.gz' \
  --pattern 'SHA256SUMS'

sha256sum --ignore-missing -c SHA256SUMS
gh attestation verify lair-linux-x86_64-vulkan.tar.gz --repo bernardofernandezz/lair
gh attestation verify SHA256SUMS --repo bernardofernandezz/lair
```

---

## 4. Configuring optional code-signing secrets

Code signing in `.github/workflows/release.yml` is strictly optional: if the certificate secrets are unset, macOS and Windows jobs skip signing cleanly and still publish verified builds.

Add secrets under **Settings → Secrets and variables → Actions** in the repository.

### macOS signing and notarization

| Secret | Required for | Description |
| --- | --- | --- |
| `APPLE_CERTIFICATE_P12` | Signing | Base64-encoded Developer ID Application `.p12` certificate (`base64 -i cert.p12 \| tr -d '\n'`) |
| `APPLE_CERTIFICATE_PASSWORD` | Signing | Export password for the `.p12` certificate |
| `APPLE_SIGNING_IDENTITY` | Signing | Exact identity string, e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_ID` | Notarization | Apple ID email for `xcrun notarytool` |
| `APPLE_TEAM_ID` | Notarization | 10-character Apple Developer Team ID |
| `APPLE_APP_PASSWORD` | Notarization | App-specific password generated at [appleid.apple.com](https://appleid.apple.com) |

- When only the first three secrets are configured, `target/release/lair` is signed with `--options runtime --timestamp` and verified with `codesign --verify --strict`.
- When all six secrets are configured, the workflow also zips the binary and submits it via `xcrun notarytool submit --wait`. The temporary keychain is always removed when the step exits.

### Windows Authenticode signing

| Secret | Required for | Description |
| --- | --- | --- |
| `WINDOWS_CERTIFICATE_PFX` | Signing | Base64-encoded code-signing `.pfx` certificate (`[Convert]::ToBase64String([IO.File]::ReadAllBytes('cert.pfx'))`) |
| `WINDOWS_CERTIFICATE_PASSWORD` | Signing | Password for the `.pfx` certificate (leave empty if unprotected) |

When `WINDOWS_CERTIFICATE_PFX` is set, the workflow signs `target\release\lair.exe` with `signtool.exe` (`/fd SHA256 /tr http://timestamp.digicert.com /td SHA256`), verifies the signature with `signtool verify /pa`, and removes the temporary `.pfx` file in a `finally` block.

---

## 5. Publishing generated package-manager manifests

Download and unpack the manifest bundle generated by `release.yml`:

```bash
gh release download v1.0.0 --repo bernardofernandezz/lair --pattern 'lair-packaging-manifests.tar.gz'
mkdir -p manifests-out
tar -xzf lair-packaging-manifests.tar.gz -C manifests-out
```

The archive contains:

```text
lair.json                                        # Scoop manifest (Vulkan GPU build)
lair-cpu.json                                    # Scoop manifest (CPU-only build)
winget/bernardofernandezz.lair.yaml              # Winget version manifest
winget/bernardofernandezz.lair.installer.yaml    # Winget installer manifest
winget/bernardofernandezz.lair.locale.en-US.yaml # Winget locale manifest
aur/PKGBUILD                                     # Arch User Repository (lair-bin)
```

### Homebrew

Updated automatically on `main` (`Formula/lair.rb`) by the `homebrew` job in `release.yml`. Verify the bot commit and test with `brew upgrade bernardofernandezz/lair/lair`.

### Scoop, Winget and AUR (`.github/workflows/packages.yml`)

`release.yml` calls `packages.yml` after the Homebrew job. To retry one release by hand: **Actions → packages → Run workflow**, with the tag (`v1.0.0`). Each submission runs only when its secret is set, and otherwise logs a notice and skips:

| Target | Secret | What it does |
| --- | --- | --- |
| **Scoop** | none (uses `GITHUB_TOKEN`) | Commits `lair.json` and `lair-cpu.json` to `bucket/` on `main`, so `scoop bucket add lair https://github.com/bernardofernandezz/lair` then `scoop install lair/lair` (or `lair/lair-cpu`) work. |
| **Winget** | `WINGET_TOKEN` | Runs `wingetcreate submit` on `winget/*.yaml`, which forks [`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs) into the token's account and opens the pull request. A classic personal access token with the `public_repo` scope. |
| **AUR** | `AUR_SSH_PRIVATE_KEY` | In an `archlinux:base-devel` container: clones `ssh://aur@aur.archlinux.org/lair-bin.git`, copies `aur/PKGBUILD`, regenerates `.SRCINFO` with `makepkg --printsrcinfo` and pushes. The private half of an SSH key whose public half is registered on the AUR account that owns `lair-bin`. The first push creates the package. |

Winget reviewers validate each pull request; watch it after the run. To submit by hand instead, unpack the bundle as above and run `wingetcreate submit --prtitle "New version: bernardofernandezz.lair version 1.0.0" --token <token> manifests-out/winget` on Windows, or for the AUR copy `aur/PKGBUILD` into a clone of `lair-bin`, run `makepkg --printsrcinfo > .SRCINFO` and push.

### Nix

`flake.nix` reads `version` directly from `Cargo.toml`. After tagging, verify `nix build` and `nix develop` against the tag.
