# Changelog

All notable changes to zerobrew will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.3] - 2026-12-31

### Added
- `zb self-update` updates a standalone install to the latest release without rerunning the installer. It downloads the release binaries for the platform, as the installer picks them, checks each against the release's `SHA256SUMS` before replacing anything, and swaps `zb`, plus `zbx` and `zb-brew` when they are installed beside it, by renaming a file written next to each, `zb` last so a rerun finishes an interrupted update. Nothing is replaced unless the new `zb --version` runs. Man pages the installer wrote are regenerated with the new `zb man`. Shell configuration is not touched. It does nothing when the running version is the latest release or newer (`0.4.0+dev` and `0.5.0-dev` builds included), or when a version cannot be parsed, and refuses a `zb` in a Homebrew Cellar ([#472](https://github.com/zerobrewhq/zerobrew/issues/472))
- `zb install --cask <token>` installs supported binary casks using Homebrew-style syntax. The opt-in `brew` entrypoint accepts `brew install --cask`, too. Existing `cask:<token>` and `homebrew/cask/<token>` forms still work, and cask artifact support is unchanged ([#486](https://github.com/zerobrewhq/zerobrew/issues/486))
- `zb man --out-dir <dir>` writes zerobrew's man pages, generated from its command-line definition: `zb.1` and a `zb-<subcommand>.1` for each subcommand. The installer writes them to `share/man/man1` beside the directory it installs `zb` into, or to `ZEROBREW_MAN_DIR`, so `man zb` works after installing. A failure there is a warning, not a failed install ([#349](https://github.com/zerobrewhq/zerobrew/issues/349), [#466](https://github.com/zerobrewhq/zerobrew/pull/466))
- `zb install` and `zb upgrade` print each formula's caveats under a `Caveats` heading after the summary, as Homebrew does: how to put a keg-only formula on PATH, where openssl@3 keeps its certificates, how to set up zsh-completions. `zb info` shows them too. Paths in them point into zerobrew's prefix ([#452](https://github.com/zerobrewhq/zerobrew/issues/452))
- The `configure_php` post-install step is supported, so `php` and the `php@*` formulae finish installing with pear, pecl and OPcache set up as Homebrew does ([#497](https://github.com/zerobrewhq/zerobrew/pull/497))

### Changed
- fontconfig's post-install `fc-cache` run is cached between installs, as the CA bundle is. The cache files it writes under `var/cache/fontconfig` are kept, keyed on fontconfig's version, its configuration under `etc/fonts` and the path and modification time of every font directory it scans, and copied back on a hit instead of rescanning every font on the system. A warm install of fontconfig, or of anything that depends on it such as harfbuzz or tesseract, no longer spends about 2.5 seconds on it: the check and copy take about 60 ms on macOS. A configuration the key cannot account for, such as a relative `<dir>`, runs `fc-cache` every time ([#448](https://github.com/zerobrewhq/zerobrew/issues/448), [#491](https://github.com/zerobrewhq/zerobrew/pull/491))
- Re-measure the README and site benchmarks on 0.4.2, wired at ~436 Mbit/s: 7.8x faster cold and 25x faster warm over 100 packages, median 7.5x cold. The in-process CA bundle is most of the change from 3.6x: ca-certificates and everything depending on it went from under 2x to 10x and more. The run and its log are under `results/2026-10-23`, with a ~80 Mbit/s run from two days earlier beside it
- The Homebrew tap is `zerobrewhq/tap`: `brew install zerobrewhq/tap/zerobrew`. The repository was renamed from `homebrew-zerobrew`, so taps of `zerobrewhq/zerobrew` and `cachebag/zerobrew` keep updating through GitHub's redirect

### Fixed
- `zb upgrade` lists each package with its installed and new versions before progress bars start. This keeps package names visible in pipes and CI logs and prevents duplicate step lines from interleaving with the bars ([#492](https://github.com/zerobrewhq/zerobrew/issues/492), [#521](https://github.com/zerobrewhq/zerobrew/pull/521))
- Running `zb` with no arguments now shows the help when `ZEROBREW_ROOT` or `ZEROBREW_AUTO_INIT` is set, as it is after `zb init`, instead of a missing-subcommand error ([#357](https://github.com/zerobrewhq/zerobrew/issues/357), [#479](https://github.com/zerobrewhq/zerobrew/pull/479))
- `zb install` now uses the binary paths for the selected platform. Errors for unsupported cask install steps and missing binary artifacts now suggest Homebrew ([#489](https://github.com/zerobrewhq/zerobrew/issues/489), [#526](https://github.com/zerobrewhq/zerobrew/pull/526))
- `zb doctor` no longer reports packages built from source as stale store refs that are `not on disk`, and `zb doctor --repair` no longer fails to clear them. A source build goes straight into the Cellar, so it has no store entry to find. Refcount mismatches on source builds are still reported and repaired ([#483](https://github.com/zerobrewhq/zerobrew/issues/483), [#484](https://github.com/zerobrewhq/zerobrew/pull/484))
- `zb migrate` no longer stops before migrating anything when one installed Homebrew formula has been removed from homebrew-core, such as `python@3.8`. Formulae `brew info` cannot find are skipped and listed, and the rest are migrated ([#502](https://github.com/zerobrewhq/zerobrew/issues/502), [#505](https://github.com/zerobrewhq/zerobrew/pull/505))
- The in-process CA bundle build knows the post-install script in the rebuilt ca-certificates 2026-12-03 bottle. The script now checks certificates in parallel and writes the same bundle, so installing it went back to running the script until its hash was added ([#532](https://github.com/zerobrewhq/zerobrew/pull/532))
- Building a formula from source installs its build dependencies first. Formulae that call `option` or `build.with?` in the class body, or `cd` in `install`, now build ([#482](https://github.com/zerobrewhq/zerobrew/pull/482))
- `zb bundle install` keeps going when a formula's post-install fails, and lists the ones that failed at the end. Before, it skipped the rest of the Brewfile ([#478](https://github.com/zerobrewhq/zerobrew/issues/478), [#495](https://github.com/zerobrewhq/zerobrew/pull/495))
- On Linux, Homebrew's prefix is also replaced in the strings inside binaries, as on macOS, when zerobrew's prefix is not longer than it. php looks for `php.ini` and its extensions through one of these. PEAR's config stays valid after its paths are rewritten, so `pear` no longer reports it as corrupted ([#497](https://github.com/zerobrewhq/zerobrew/pull/497))
- Binaries whose names only differ after the last dot, such as `mkfs.ext2`, `mkfs.ext3` and `mkfs.ext4`, are no longer left corrupt or unpatched on Linux. They were patched in parallel through the same temporary file ([#499](https://github.com/zerobrewhq/zerobrew/pull/499))
- The shell config `zb init` writes adds zerobrew's `lib/pkgconfig` to `PKG_CONFIG_PATH` once, not again every time it is loaded ([#500](https://github.com/zerobrewhq/zerobrew/pull/500))
- Source downloads that take longer than five minutes no longer fail while data is still arriving. They now time out after 30 seconds without a connection, or five minutes without any data ([#501](https://github.com/zerobrewhq/zerobrew/pull/501))

### Security
- Update `zstd` to 0.14.3, with `zstd-safe` 8.2.0 and `zstd-sys` 2.1.2, for RUSTSEC-2026-0391, 0398, 0403 and 0410. zerobrew only uses the streaming decoder, on bottles and sources it has checksummed ([#485](https://github.com/zerobrewhq/zerobrew/pull/485))
- Update `rusqlite` to 0.41, which bundles SQLite 3.54.1 through `libsqlite3-sys` 0.39.1, for RUSTSEC-2026-0459, and `url` to 2.5.9 for RUSTSEC-2026-0592 ([#509](https://github.com/zerobrewhq/zerobrew/pull/509))
- Update `serde_json` to 1.0.158 for RUSTSEC-2026-0649, 0650 and 0659 ([#536](https://github.com/zerobrewhq/zerobrew/pull/536))

## [0.4.2] - 2026-10-21

### Added
- Source builds can call `generate_completions_from_executable`, which Homebrew formulae use to write bash, zsh, fish and pwsh completions by running the tool they just built. Same arguments and `shell_parameter_format` table as Homebrew. A run that fails aborts the build and reports its command, and no completion file is left behind ([#468](https://github.com/zerobrewhq/zerobrew/pull/468))

### Changed
- The CA bundle ca-certificates builds in post-install is built in process instead of by the formula's script, which runs several hundred `openssl` and `security` processes one at a time. The port follows the script line for line, down to the order bash's glob gives the certificates, and only applies to script versions it was checked against, by hash: the 2026-09-25 and 2026-10-20 scripts, the latter of which drops three roots by public key. Any other version runs as before, with a warning, and the parity harness fails on it so the port gets updated. A test builds the bundle both ways and compares the bytes. A cold install of ca-certificates, or of anything that depends on it, no longer spends about 13 seconds on macOS or 6 on Linux building it. The cache is now keyed on the script as well as the Mozilla bundle and the system trust store, so existing caches rebuild once ([#469](https://github.com/zerobrewhq/zerobrew/pull/469), [#475](https://github.com/zerobrewhq/zerobrew/pull/475))
- Post-install steps run with `LC_ALL=C`, so what a step writes does not depend on the user's language settings. ca-certificates' script orders its bundle by a glob, which bash sorts by locale ([#469](https://github.com/zerobrewhq/zerobrew/pull/469))

### Fixed
- The standalone installer and `zb init` agree on where `zb` lives. The installer put the binaries in `~/.local/bin` while the shell config `zb init` wrote said `~/.zerobrew/bin`, so rerunning the installer after sourcing that config installed a second copy and left the first behind. The installer now exports the directory it chose and `zb init` writes that one, in the config and in the instructions `--no-modify-path` prints ([#473](https://github.com/zerobrewhq/zerobrew/issues/473), [#474](https://github.com/zerobrewhq/zerobrew/pull/474))

### Security
- Update `zip` to 9.0.5 for RUSTSEC-2026-0367, 0368 and 0369, which let a crafted archive escape its extraction directory through symlinks and keep setuid bits. zerobrew only extracts bottles and sources it has checksummed, but the fix costs nothing
- Update `rustls-webpki` to 0.103.16 and `webpki-roots` to 1.0.10 for RUSTSEC-2026-0381 and 0382, under which distrusted emSign intermediates could still verify

## [0.4.1] - 2026-10-15

### Added
- Formulae's post-install steps now run after installing, the same declarative steps Homebrew 7 publishes in its API: `run`, `symlink`, `copy`, `mkdir_p`, `set_permissions`, `inreplace`, `change_dylib_id` and the rest. ca-certificates builds its cert bundle, openssl@3 links to it, node gets its `npm`, python's venv scripts become writable. A step that fails leaves the package installed and linked, is reported after the summary, and makes the command exit non-zero. Steps that need sudo and a few formula-specific ones (`bootstrap_cpython`, `configure_php`, `init_data_dir`, `configure_gcc_runtime` on Linux) are reported as unsupported rather than skipped ([#438](https://github.com/zerobrewhq/zerobrew/issues/438), [#444](https://github.com/zerobrewhq/zerobrew/pull/444))
- The CA bundle ca-certificates builds in post-install is cached under `cache/post-install`, keyed on the Mozilla bundle and the system trust store, so reinstalling it or anything that depends on it copies the bundle instead of spending five seconds rebuilding it. The bytes are the script's own ([#438](https://github.com/zerobrewhq/zerobrew/issues/438), [#447](https://github.com/zerobrewhq/zerobrew/pull/447))
- `zb postinstall <formula>...` runs the post-install steps of installed packages again, like `brew postinstall`. Run it once for packages installed by earlier releases ([#438](https://github.com/zerobrewhq/zerobrew/issues/438), [#444](https://github.com/zerobrewhq/zerobrew/pull/444))
- An opt-in `brew` command for Homebrew muscle memory. `zb install-alias brew` creates `brew -> zb-brew` beside `zb`, `zb install-alias brew --remove` deletes it, and `install.sh --brew-compat` enables it during installation. It forwards `install`, `uninstall`, `list`, `info`, `outdated`, `upgrade`, `doctor`, `bundle` and `update` to `zb`, and runs `zb gc` for `cleanup`. Other commands and flags such as `search`, `tap` and `--cask` fail with a compatibility error. It refuses to replace an existing `brew`, and `zb migrate` refuses to use it as the Homebrew to migrate from ([#443](https://github.com/zerobrewhq/zerobrew/issues/443), [#455](https://github.com/zerobrewhq/zerobrew/pull/455))
- Formulae can call `with_env` in source builds, which sets environment variables for the length of a block and restores them afterwards, as Homebrew does ([#442](https://github.com/zerobrewhq/zerobrew/issues/442), [#461](https://github.com/zerobrewhq/zerobrew/pull/461))

### Changed
- `--auto-init`, `ZEROBREW_AUTO_INIT` and `zb reset` create the data directories without touching shell configuration. Before, running any command with a throwaway root or prefix rewrote `~/.zshenv` and the like to point at it. Only an explicit `zb init` writes shell configuration now, so answering yes to the first-run prompt no longer adds zerobrew to `PATH` either ([#445](https://github.com/zerobrewhq/zerobrew/issues/445), [#456](https://github.com/zerobrewhq/zerobrew/pull/456))

### Fixed
- An unsupported post-install step now says `step type \`configure_php\` is not supported yet` instead of printing serde's list of every step type zerobrew knows ([#449](https://github.com/zerobrewhq/zerobrew/issues/449), [#453](https://github.com/zerobrewhq/zerobrew/pull/453))
- A keg entry that is a symlink back to the path it would be linked at, like llvm's `etc/clang -> ../../../../etc/clang`, is no longer followed and reported as conflicting with itself. llvm installed but never linked on Linux because of it. Links into another keg's `opt` at the same relative path, which split formulae use, are skipped too, as Homebrew does ([#188](https://github.com/zerobrewhq/zerobrew/issues/188), [#451](https://github.com/zerobrewhq/zerobrew/pull/451))
- Source downloads declared `using: :nounzip` are staged as the downloaded file instead of failing with `invalid gzip header` reported as store corruption. A source that isn't a gzip, xz, zstd or zip archive now fails with `unsupported archive format`, and a source with a download strategy zerobrew can't fetch, like `:git`, falls back to the bottle or is reported as unsupported ([#442](https://github.com/zerobrewhq/zerobrew/issues/442), [#454](https://github.com/zerobrewhq/zerobrew/pull/454))
- Relocatable object files (`.o`) in a bottle are no longer handed to the ELF patcher on Linux. Nothing in them needs patching, and C++ objects failed to parse, so installing llvm or rust printed hundreds of `failed to patch ELF` warnings ([#346](https://github.com/zerobrewhq/zerobrew/issues/346), [#459](https://github.com/zerobrewhq/zerobrew/pull/459))

### Security
- Update `quinn-proto` to 0.11.19 for five RustSec advisories, and `object` to 0.40, which moves zerobrew's own use of `ruzstd` to 0.9.1 for RUSTSEC-2026-0344. `arwen` still pulls in `ruzstd` 0.8.3 through `object` 0.38, but only through compressed-section reads that zerobrew never makes, so the advisory is ignored in `.cargo/audit.toml` until arwen updates
- Update `rustls` to 0.23.46 for RUSTSEC-2026-0346, 0347, 0348 and 0349 ([#465](https://github.com/zerobrewhq/zerobrew/pull/465))

## [0.4.0] - 2026-10-07

### Added
- `zb doctor` reports installed packages that load a library that no longer exists, such as after a dependency changed major version. macOS only for now, and report-only
- `ZEROBREW_API_AUTO_UPDATE_SECS` sets how long the formula index is trusted before it is checked against the API again, like Homebrew's `HOMEBREW_API_AUTO_UPDATE_SECS`. Defaults to 600 ([#431](https://github.com/zerobrewhq/zerobrew/pull/431))
- `zb update` reports how many formulas it indexed ([#431](https://github.com/zerobrewhq/zerobrew/pull/431))
- The parity harness covers `sqlite`, whose rpaths carry placeholders ([#427](https://github.com/zerobrewhq/zerobrew/pull/427))
- CI times each parity formula plus `node` and `python@3.14`, cold and warm, with Homebrew, with zerobrew and with the last zerobrew release on the same runner. The nightly run fails if zerobrew is less than 1.5x faster than Homebrew cold or 3x warm on any formula, or more than 20% slower than the last release over all of them. It runs in its own workflow on pull requests that touch the install code, and comments the table ([#426](https://github.com/zerobrewhq/zerobrew/pull/426), [#428](https://github.com/zerobrewhq/zerobrew/pull/428), [#434](https://github.com/zerobrewhq/zerobrew/pull/434))

### Changed
- Bottles are relocated in-process on macOS: load commands are rewritten in place instead of running `otool` and one `install_name_tool` per library reference, which copied the whole binary each time. Warm installs of packages with many libraries are 3x to 17x faster (node 11.6s to 0.7s, llvm 7.4s to 2.2s) ([#427](https://github.com/zerobrewhq/zerobrew/pull/427))
- Bottles are relocated once, when they enter the store, and installing clones the finished keg into the Cellar. Reinstalling a package no longer redoes the relocation: warm installs of node and its 24 dependencies went from 1.95s to 0.78s and llvm from 2.2s to 0.38s. Store entries written by earlier releases are rebuilt from the cached download the first time they are used ([#429](https://github.com/zerobrewhq/zerobrew/pull/429))
- Bottles are downloaded over one kept-alive connection pool with one registry token fetched for the whole install, instead of three fresh connections and an auth round trip per bottle. HTTP/2 is negotiated for the first time: the TLS configuration handed to reqwest never offered it. A cold install of a small package went from ~1.3s to ~0.9s and node's 25 bottles from ~4.5s to ~3.2s. Failed downloads are retried and then fall back to `HOMEBREW_BOTTLE_MIRRORS` ([#430](https://github.com/zerobrewhq/zerobrew/pull/430))
- Formulas are resolved from a local index of Homebrew's bulk API file instead of one request per dependency level. The index is refreshed at most every ten minutes, `zb update` refreshes it on demand, and `zb outdated` reads it instead of parsing the whole file. The API cache schema is now v2 and migrates in place. Installing node and its 24 dependencies from a warm cache went from 0.78s to 0.19s ([#431](https://github.com/zerobrewhq/zerobrew/pull/431))
- Bottles are unpacked and relocated while they download, several at a time, instead of one after another once every download finished. Installing llvm from nothing went from ~11s to ~7.5s, which is the transfer time of its bottle; node and its dependencies from 3.2s to 2.2s ([#432](https://github.com/zerobrewhq/zerobrew/pull/432))
- Re-measure the README and site benchmarks with the new install path: 6.6x faster cold and 68x faster warm over 100 packages on a ~318 Mbit/s link, and 3.3x cold on a ~69 Mbit/s one. Both runs and their logs are under `results/`, and `just bench` refreshes the formula index untimed after each reset ([#435](https://github.com/zerobrewhq/zerobrew/pull/435))
- `sw_vers` is run once per process instead of twice per formula while planning ([#431](https://github.com/zerobrewhq/zerobrew/pull/431))
- The repository moved to the [`zerobrewhq`](https://github.com/zerobrewhq/zerobrew) organisation. Old `lucasgelfond/zerobrew` links redirect, and the install script and release downloads now use the new address
- The Homebrew tap moved to `zerobrewhq/zerobrew`. Installs from `cachebag/zerobrew` keep updating, since that tap was transferred rather than replaced
- `zb install` no longer upgrades dependencies that are already installed. Installing a package only installs the dependencies that are missing, and `zb upgrade <pkg>` only upgrades the package you name. Use `zb upgrade` to bring everything up to date

### Removed
- The chunked and racing download paths. Neither ever ran against GHCR: the probe that gated them always got a 401, and the extra connections could only take over after the first one failed. Parallel ranges also measured slower than one stream ([#430](https://github.com/zerobrewhq/zerobrew/pull/430))
- The `otool`, `install_name_tool`, `xattr` and per-file `codesign -v` spawns during relocation. Signing happens in batches; quarantine attributes are removed with `removexattr` ([#427](https://github.com/zerobrewhq/zerobrew/pull/427))

### Fixed
- Placeholder rpaths (`@@HOMEBREW_PREFIX@@` in `LC_RPATH`) are now rewritten. The old pass read `otool -L`, which does not list rpaths, so 102 of 842 Mach-O files in one install still carried them ([#427](https://github.com/zerobrewhq/zerobrew/pull/427))
- When a bottle pinned to `/opt/homebrew` is installed under a custom prefix, rewrite the hardcoded paths in every binary file, not only Mach-O ones, so static libraries like `pkgconf`'s `libpkgconf.a` no longer point at `/opt/homebrew`. A shorter prefix is now padded with `/` instead of NUL, which cut such paths off at the prefix. Found by the parity harness ([#421](https://github.com/zerobrewhq/zerobrew/issues/421))
- Link directories the way Homebrew does: `include/<pkg>`, `share/doc/<pkg>` and the like become one symlink, while shared directories such as `lib/pkgconfig`, `share/man/man1` and `lib/python3.x` are real directories filled file by file. Subdirectories of `bin` and generated caches like `lib/charset.alias` are no longer linked. Existing prefixes keep working: a second keg adding to a linked directory still gets merged in ([#423](https://github.com/zerobrewhq/zerobrew/issues/423))
- Link a formula's aliases and old names under `opt/` too, as Homebrew does, so `opt/pkg-config` reaches `pkgconf` ([#421](https://github.com/zerobrewhq/zerobrew/issues/421))

## [0.3.5] - 2026-09-30

### Fixed
- Stop linking `libexec` into the prefix, matching Homebrew. Since 0.3.4, installing a second Python version (such as one pulled in by `node`) failed with link conflicts ([#413](https://github.com/zerobrewhq/zerobrew/issues/413))
- Link `sbin` and add it to `PATH`, so tools like `php-fpm` are available. Existing setups pick up the `PATH` change the next time the installer or `zb init` runs ([#414](https://github.com/zerobrewhq/zerobrew/issues/414))
- Record installs made through an alias, like `zb install python` or `node`'s dependency on `python` on Linux, under the formula's own name. `zb doctor --repair` now renames existing alias records instead of deleting them and uninstalling the package ([#415](https://github.com/zerobrewhq/zerobrew/issues/415))
- `zb doctor --repair` keeps repairing until nothing is left, instead of taking several runs ([#416](https://github.com/zerobrewhq/zerobrew/issues/416))

## [0.3.4] - 2026-09-30

### Changed
- Homebrew installs now use the `cachebag/zerobrew` tap, which is updated automatically for every release. The old `lucasgelfond/zerobrew` tap was stuck at v0.1.1 ([#386](https://github.com/zerobrewhq/zerobrew/issues/386))
- On Intel Macs, bottles pinned to `/usr/local` (including tap bottles) are built from source instead of being installed with paths that can't be rewritten for `/opt/zerobrew`, matching Homebrew ([#286](https://github.com/zerobrewhq/zerobrew/issues/286))
- Re-measure the README and site benchmarks with both tools starting from the same state, and record versions, hardware and bandwidth ([#394](https://github.com/zerobrewhq/zerobrew/issues/394))

### Fixed
- Don't overwrite a shell config that `zb init` can't read, such as one with non-UTF-8 bytes ([#400](https://github.com/zerobrewhq/zerobrew/pull/400))
- Install the default config files bottles ship in `etc` and `var` (such as `php.ini` and `openssl.cnf`) into the prefix, keeping any edits and writing new defaults alongside as `<name>.default` ([#390](https://github.com/zerobrewhq/zerobrew/issues/390))
- Replace Homebrew placeholders in scripts that contain binary data and recompute PHP archive signatures afterwards, which broke `composer` on macOS ([#389](https://github.com/zerobrewhq/zerobrew/issues/389))
- Only rewrite the Homebrew prefix a bottle was built with, so `/usr/local` paths on Apple Silicon are no longer rewritten or reported as unrelocatable ([#286](https://github.com/zerobrewhq/zerobrew/issues/286))
- Report `install_name_tool` failures instead of ignoring them, and keep entitlements and hardened runtime flags when re-signing patched binaries ([#300](https://github.com/zerobrewhq/zerobrew/issues/300))
- Text files that aren't valid UTF-8 now get their Homebrew placeholders replaced

## [0.3.3] - 2026-09-29

### Changed
- Bump MSRV to 1.96, required to build the latest `cargo-audit` in CI ([#393](https://github.com/zerobrewhq/zerobrew/pull/393))
- Refresh `Cargo.lock` for audit findings: `crossbeam-epoch` (RUSTSEC-2026-0204), `quinn-proto` (RUSTSEC-2026-0185), and `anyhow` (RUSTSEC-2026-0190) ([#393](https://github.com/zerobrewhq/zerobrew/pull/393))
- Update `h2` to resolve a `cargo audit` finding

### Fixed
- Respect Homebrew's `keg_only` field for versioned formulae instead of treating every `@` formula as keg-only, so formulae like `python@3.x` and `gcc@N` are linked like they are in Homebrew ([#403](https://github.com/zerobrewhq/zerobrew/pull/403))
- Fix the build on macOS 27 by bumping `reqwest`
- Relink on upgrade/reinstall: symlinks owned by another version of the same formula — including dangling links left behind by removed kegs — are now replaced during linking instead of failing the link step as conflicts with the formula itself, which left `bin`/`opt` pointing at the old version while the DB reported the new one ([#393](https://github.com/zerobrewhq/zerobrew/pull/393))

## [0.3.2] - 2026-06-11

### Security
- Verify SHA-256 checksums for resource and URL patch downloads in the formula build shim before extraction or application (CVE-2026-53970)

## [0.3.1] - 2026-05-30

### Fixed
- Centralize a single, sandbox-tolerant rustls `ClientConfig` in `network::tls`: prefer native roots, and fall back to the bundled webpki-roots Mozilla roots when no system trust store is available ([#375](https://github.com/zerobrewhq/zerobrew/pull/375))
- Correct migration behavior on unplannable formulas ([#380](https://github.com/zerobrewhq/zerobrew/pull/380))

### Changed
- Clarify standalone installer shell setup and update flow: surface `zb init` output, print shell-specific reload commands after shell config changes, print exact `export`/fish commands for `--no-modify-path`, report installed/updated/already-current status on reruns, and warn when an older `zb` still appears earlier in `PATH` ([#381](https://github.com/zerobrewhq/zerobrew/pull/381))
- Clarify `zb update` help/output and README update docs so users know `zb update` refreshes package metadata while the installer or Homebrew updates the `zb` binary itself ([#381](https://github.com/zerobrewhq/zerobrew/pull/381))

## [0.3.0] - 2026-05-29

### Added
- Eleventy-based homepage with responsive styling, interactive panels, benchmark/install content, and site assets ([#309](https://github.com/zerobrewhq/zerobrew/pull/309))
- `zb doctor` command with `--repair` flag for state diagnosis, recovery, orphaned store entries, and broken symlinks ([#314](https://github.com/zerobrewhq/zerobrew/pull/314))
- Chinese translation of the README ([#316](https://github.com/zerobrewhq/zerobrew/pull/316))
- `zb upgrade` command to upgrade installed packages, with `--build-from-source` and `--no-link` flags; supports upgrading all outdated packages or specific ones by name ([#369](https://github.com/zerobrewhq/zerobrew/pull/369))

### Fixed
- Validate root/prefix paths before passing to sudo to prevent shell injection ([#311](https://github.com/zerobrewhq/zerobrew/pull/311))
- Regex matches only version segments within Cellar-style paths when patching Mach-O binary strings ([#317](https://github.com/zerobrewhq/zerobrew/pull/317))
- Update vulnerable `aws-lc-sys`, `aws-lc-rs`, and `rustls-webpki` dependencies ([#318](https://github.com/zerobrewhq/zerobrew/pull/318))
- Make `just fmt` apply formatting and document the workflow ([#319](https://github.com/zerobrewhq/zerobrew/pull/319))
- Resolve formula aliases and oldnames after API 404s ([#332](https://github.com/zerobrewhq/zerobrew/pull/332))
- Skip linking `libexec` Python `site-packages` paths to avoid conflicts ([#368](https://github.com/zerobrewhq/zerobrew/pull/368))
- Make `zb upgrade` clean old cellar metadata, stay idempotent after download failures, and exit non-zero for missing requested packages ([#369](https://github.com/zerobrewhq/zerobrew/pull/369))
- Ignore stale macOS prefix environment defaults when initializing or resolving paths ([#372](https://github.com/zerobrewhq/zerobrew/pull/372))
- Resolve Linux `uses_from_macos` dependencies, rewrite Linuxbrew bottle paths, and restrict Linux bottle fallback by architecture ([#373](https://github.com/zerobrewhq/zerobrew/pull/373))

### Changed
- Split monolithic install module into focused submodules ([#312](https://github.com/zerobrewhq/zerobrew/pull/312))
- Split monolithic download module into focused submodules ([#313](https://github.com/zerobrewhq/zerobrew/pull/313))
- Document Homebrew tap installation as an alternative install method ([#325](https://github.com/zerobrewhq/zerobrew/pull/325))
- Refresh dependency lockfile entries ([#330](https://github.com/zerobrewhq/zerobrew/pull/330))
- Make migration install only leaf formulae from Homebrew ([#333](https://github.com/zerobrewhq/zerobrew/pull/333))
- Prefer direct Homebrew install instructions in README files ([#337](https://github.com/zerobrewhq/zerobrew/pull/337))
- Refresh `Cargo.lock` for audit findings ([#345](https://github.com/zerobrewhq/zerobrew/pull/345), [#363](https://github.com/zerobrewhq/zerobrew/pull/363))
- Pin release workflow Ubuntu runners to 22.04 for stability ([#352](https://github.com/zerobrewhq/zerobrew/pull/352))
- Add CLI help text for command arguments and flags ([#355](https://github.com/zerobrewhq/zerobrew/pull/355))
- Add and then revert the security scanning workflow ([#354](https://github.com/zerobrewhq/zerobrew/pull/354), [#358](https://github.com/zerobrewhq/zerobrew/pull/358))


## [0.2.1] - 2026-03-14

### Fixed
- Fix `zb outdated` panic caused by clap type mismatch between global `verbose` (u8 count) and subcommand `verbose` (bool) flags ([#308](https://github.com/zerobrewhq/zerobrew/pull/308))

## [0.2.0] - 2026-03-12

### Added
- Batch processing for `zb migrate` command ([#285](https://github.com/zerobrewhq/zerobrew/pull/285))
- `zb outdated` command with `--quiet`/`--verbose`/`--json` output modes ([#266](https://github.com/zerobrewhq/zerobrew/pull/266))
- `zb update` command ([#266](https://github.com/zerobrewhq/zerobrew/pull/266))
- Tracing-based internal logging with `-v`/`--verbose` and `-q`/`--quiet` flags ([#275](https://github.com/zerobrewhq/zerobrew/pull/275))
- Configurable UI theme and writer-based output layer ([#274](https://github.com/zerobrewhq/zerobrew/pull/274))
- Fuzzy formula suggestions on missing package errors ([#279](https://github.com/zerobrewhq/zerobrew/pull/279))
- `ZEROBREW_API_URL` support and persistent API cache ([#252](https://github.com/zerobrewhq/zerobrew/pull/252))
- Build provenance attestation in release workflow ([#247](https://github.com/zerobrewhq/zerobrew/pull/247))

### Fixed
- Added SQLite schema versioning with sequential migrations and downgrade protection([#305](https://github.com/zerobrewhq/zerobrew/pull/305))
- Global lock on installer to prevent concurrent install corruption ([#304](https://github.com/zerobrewhq/zerobrew/pull/304))
- Strip zerobrew's bin paths from `PATH` during install to prevent dyld errors on re-install ([#289](https://github.com/zerobrewhq/zerobrew/pull/289))
- Warn when Mach-O in-place patching is skipped due to prefix length mismatch (Intel Mac) ([#286](https://github.com/zerobrewhq/zerobrew/issues/286))
- Prefer compatible macOS bottle tags over newer ones ([#283](https://github.com/zerobrewhq/zerobrew/pull/283))
- Ruby syntax backwards compatibility for source builds ([#282](https://github.com/zerobrewhq/zerobrew/pull/282))
- Skip extraction on raw binaries and copy to keg bin dir directly ([#278](https://github.com/zerobrewhq/zerobrew/pull/278))
- Chunked download robustness and memory efficiency ([#270](https://github.com/zerobrewhq/zerobrew/pull/270))
- Skip libexec virtualenv metadata links to avoid cross-formula conflicts ([#248](https://github.com/zerobrewhq/zerobrew/pull/248))
- Link formulas on Linux when Homebrew marks them keg-only ([#249](https://github.com/zerobrewhq/zerobrew/pull/249))
- Preprocess resolver before parsing ([#244](https://github.com/zerobrewhq/zerobrew/pull/244))

### Changed
- Eliminate unwraps, reduce allocations, decompose install path ([#292](https://github.com/zerobrewhq/zerobrew/pull/292))
- Removed `--yes` alias from global `--auto-init` flag ([#287](https://github.com/zerobrewhq/zerobrew/pull/287))

## [0.1.2] - 2026-02-15

### Added
- Local source build fallback — compile packages from source when no bottle is available ([#212](https://github.com/zerobrewhq/zerobrew/pull/212))
- `--build-from-source` / `-s` flag for `zb install` ([#212](https://github.com/zerobrewhq/zerobrew/pull/212))
- External tap and cask support with safer install/uninstall behavior ([#203](https://github.com/zerobrewhq/zerobrew/pull/203))
- GitHub release installs with clone fallback ([#198](https://github.com/zerobrewhq/zerobrew/pull/198))
- Source-only tap formula support with scoped parsing ([#232](https://github.com/zerobrewhq/zerobrew/pull/232))
- Resolve tap formulas from `Formula/`, `HomebrewFormula/`, and repo root ([#231](https://github.com/zerobrewhq/zerobrew/pull/231))
- `zb bundle dump` subcommand with Brewfile syntax support ([#218](https://github.com/zerobrewhq/zerobrew/pull/218))

### Fixed
- Include zbx binaries in GitHub releases ([#229](https://github.com/zerobrewhq/zerobrew/pull/229))
- Preserve execute bit when patching Mach-O binary strings ([#228](https://github.com/zerobrewhq/zerobrew/pull/228))
- Skip patching when new prefix is longer than old ([#227](https://github.com/zerobrewhq/zerobrew/pull/227))
- Prevent bricked installs from link conflicts, respect keg-only formulas ([#207](https://github.com/zerobrewhq/zerobrew/pull/207))
- Default macOS prefix to `/opt/zerobrew` to stay within the 13-char Mach-O path limit ([#206](https://github.com/zerobrewhq/zerobrew/pull/206))
- Shell init management and fish support ([#200](https://github.com/zerobrewhq/zerobrew/pull/200))
- Remove `-D` flag from install since directories are already created ([#221](https://github.com/zerobrewhq/zerobrew/pull/221))
- Force static liblzma linking and verify macOS binaries ([#222](https://github.com/zerobrewhq/zerobrew/pull/222))
- Formula token normalization across crates ([#230](https://github.com/zerobrewhq/zerobrew/pull/230))
- Default macOS prefix to root on install scripts ([#239](https://github.com/zerobrewhq/zerobrew/pull/239))

### Changed
- Refreshed README with banner and star history ([#224](https://github.com/zerobrewhq/zerobrew/pull/224))

## [0.1.1] - 2026-02-08

Initial release of zerobrew - a fast, modern package manager. We're excited for our pilot release and 
want to thank all of the support from all channels, as well as all of our contributors up to this point. 

To get an idea of the initial features zerobrew supports, take a look at the [README](https://github.com/zerobrewhq/zerobrew#readme).

See the [full commit history](https://github.com/zerobrewhq/zerobrew/commits/v0.1.1) for more details.

[Unreleased]: https://github.com/zerobrewhq/zerobrew/compare/v0.4.3...HEAD
[0.4.3]: https://github.com/zerobrewhq/zerobrew/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/zerobrewhq/zerobrew/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/zerobrewhq/zerobrew/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/zerobrewhq/zerobrew/compare/v0.3.5...v0.4.0
[0.3.5]: https://github.com/zerobrewhq/zerobrew/compare/v0.3.4...v0.3.5
[0.3.4]: https://github.com/zerobrewhq/zerobrew/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/zerobrewhq/zerobrew/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/zerobrewhq/zerobrew/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/zerobrewhq/zerobrew/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/zerobrewhq/zerobrew/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/zerobrewhq/zerobrew/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/zerobrewhq/zerobrew/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/zerobrewhq/zerobrew/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/zerobrewhq/zerobrew/releases/tag/v0.1.1
