# Development

## Toolchain

- Rust `1.100.1`, pinned in `rust-toolchain.toml` (edition 2024).
- macOS: Xcode command line tools. Linux: the GPUI native dependencies
  (Wayland/X11, xkbcommon, fontconfig, Vulkan); see the GPUI Kit installation guide.

## Dependencies

| Dependency | Version | Notes |
| --- | --- | --- |
| `gpui-kit` | `=1.0.0` | Pins the official GPUI as `gpui =0.3.0`. Never add `gpui` directly. |
| `sqlx` | `0.9.1` | `runtime-tokio`, `sqlite`, `migrate`, `macros`, `derive` |
| `tokio` | `1.54` | The runtime is built by `termon-core` only; other crates use its types and tasks, never their own runtime (tests excepted) |

`Cargo.lock` is committed. Upgrade GPUI Kit deliberately: read its release
notes and re-run the UI tests. From 1.0 the Kit's own API follows semver;
GPUI itself (re-exported as `gpui_kit::*`) changes only in 1.x minor
releases, listed under "GPUI upgrade" in their notes, so keep the exact pin
and read those notes before moving to 1.1. 1.0 has a `driver` feature for
screenshot automation; Termon doesn't enable it yet, so visual checks are
manual for now.

## Commands

```sh
cargo run                                   # the app
TERMON_DATA_DIR=/tmp/termon-dev cargo run
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`RUST_LOG=debug` raises log verbosity.

### App icon and bundle (macOS)

`assets/Neon Terminal Command Icon.png` is the source logo (`ICON_SOURCE`
in the Makefile; `ICON_CROP` is the share of the shorter side kept and the
crop's vertical centre). `make icons` crops it into Apple's
icon grid (`scripts/make-app-icon.swift`) and writes `assets/app/AppIcon.icns`,
`icon-1024.png` and `icon-512.png`. `make bundle` builds the release binary
and wraps it in `target/release/Termon.app` (`scripts/bundle-macos.sh`,
bundle id `dev.termon.Termon`, ad-hoc signed). A plain `cargo run` binary
has no bundle, so the Dock shows a generic icon for it.

## Packaging and releases

| Command | Output (`target/dist/`) |
| --- | --- |
| `make dmg` | `Termon-<v>-macos-<arm64\|x86_64>.dmg` for this Mac |
| `make dmg-universal` | `Termon-<v>-macos-universal.dmg` (both architectures, `lipo`) |
| `make package-linux` | `.deb` (cargo-deb), `.AppImage` (appimagetool 1.9.0, checksum-pinned), `.tar.gz` |

Each file gets a `.sha256`.

**macOS** (`scripts/package-macos.sh`, `scripts/bundle-macos.sh`):
- Builds with `--locked` and wraps the binary in `Termon.app`.
- **Signing:** the first identity found is used:
  - `TERMON_SIGN_IDENTITY`;
  - the self-signed **Termon Local Signing** certificate, which `scripts/make-signing-cert.sh` creates once in your login keychain;
  - otherwise ad-hoc.
- **Why the local certificate matters:** the keychain lets an app read Termon's saved passwords and keys by matching its designated requirement.
  - Ad-hoc builds have a requirement of `cdhash …`, which is new on every build, so macOS asks again after each rebuild.
  - With the local certificate the requirement is `identifier "dev.termon.Termon" and certificate leaf = H"…"`, the same for every build, so **Always Allow** sticks. Checked by signing two different builds.
- **Release builds:** CI builds (no certificate) are ad-hoc and not notarized; Gatekeeper refuses the first open; users allow it once (README, "First open on macOS"). Each release is ad-hoc signed with a new `cdhash`, so the keychain asks again after every update. Builds from `cargo run` aren't bundled, so their keychain prompts don't carry over to the app.
- **Adding a real certificate later:** swap the `codesign --sign -` line for a Developer ID identity with `--options runtime`, then notarize with `xcrun notarytool` and staple the DMG.

**Homebrew** (`scripts/update-homebrew-cask.sh`, `.github/workflows/homebrew.yml`):
- The cask lives in the tap `mdsohelmia/homebrew-termon` (`Casks/termon.rb`); users run `brew install --cask mdsohelmia/termon/termon`, which trusts only that cask.
- Publishing a release runs `homebrew.yml`: it reads the universal DMG's `.sha256` from the release and pushes the new cask. It needs the `TAP_TOKEN` secret (a fine-grained token with Contents read and write on the tap only); without it the job only warns. It can also be run by hand with a tag.
- The official `homebrew/cask` tap requires signed and notarized apps, so Termon stays in its own tap until it has a Developer ID. Homebrew quarantines cask downloads; after checking the SHA-256, the cask's `postflight_steps` clear the flag (`xattr -dr com.apple.quarantine`), so the first open needs no Open Anyway.

**Linux** (`scripts/package-linux.sh`, metadata in `apps/desktop/Cargo.toml` under `[package.metadata.deb]`, assets in `assets/linux/`):
- Installs a desktop entry `dev.termon.Termon.desktop`, AppStream metainfo, and hicolor icons from 32 to 512 px.
- **Launcher matching:** the window's app id is `dev.termon.Termon`, so docks match the window to its launcher.
- **Not bundled:** the AppImage doesn't include system libraries (Vulkan, xkbcommon, fontconfig, Wayland/X11); desktops have them.
- **Build dependencies:** `scripts/install-linux-deps.sh`.

**CI** (`.github/workflows/`):
- `ci.yml`: on pushes to `main` and on pull requests, runs fmt, clippy and tests on macOS and Ubuntu 24.04. Changes to Markdown, `docs/` or the licence alone skip it. Only `main` saves the build cache.
- `release.yml`: runs on a `v*` tag matching the workspace version.
  - Builds the Apple silicon and Intel binaries at the same time on two macOS runners, then joins them into the universal DMG (`TERMON_PREBUILT=1 scripts/package-macos.sh universal`). A tag can't read caches an earlier tag saved, only `main`'s, so `release-cache.yml` keeps the release caches warm on `main`: when `Cargo.lock` or the toolchain changes, weekly (unused caches expire after 7 days), or by hand. Release jobs only read them.
  - Builds the Linux packages on Ubuntu 22.04, for an older glibc.
  - Creates a **draft** release with every file attached, to check and publish by hand.

To release:
1. Bump `version` in the root `Cargo.toml`.
2. Update the release entry in `assets/linux/dev.termon.Termon.metainfo.xml`.
3. Commit, then tag `v<version>` and push the tag.

## Tests

| Level | Where | What |
| --- | --- | --- |
| Domain | `termon-hosts`, `termon-settings` | validation, search, serialization |
| Storage | `termon-storage/tests` | CRUD, tags, groups, settings, reopen, file mode |
| Services | `termon-core` | validation before persistence, error mapping |
| Platform | `termon-platform` | data folder and file permissions |
| UI integration | `termon-ui/src/tests.rs` | real `Workspace` in a headless window, driven by pointer and keyboard |

UI tests use `#[gpui_kit::test]` with `gpui_kit::test::TestWindowExt`. Service
calls complete on real Tokio threads, so tests call
`cx.executor().allow_parking()` and wait with the `settle` helper instead of
GPUI's simulated clock.

## Rules

- Before using a GPUI Kit API, read its source in `~/.cargo/registry/src/*/gpui-component-1.0.0`
  or the stories in the GPUI Kit repository at tag `v1.0.0`. Do not guess.
- Follow [docs/UI_DESIGN_SYSTEM.md](docs/UI_DESIGN_SYSTEM.md).
- SQL queries must be `&'static str` (SQLx 0.9 rejects dynamic SQL); share
  column lists with a `macro_rules!` + `concat!`, not `format!`.
- Each milestone: fmt, clippy, tests, docs, checklist in `docs/ROADMAP.md`.
