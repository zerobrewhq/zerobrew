use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use zb_core::{ConflictedLink, Error};

/// Keg directories linked into the prefix. Like Homebrew, `libexec` is not
/// linked: it holds files private to a keg, like the Python formulae's
/// unversioned `python` and `pip`, which would collide across versions.
const LINK_DIRS: &[&str] = &[
    "bin",
    "sbin",
    "lib",
    "include",
    "share",
    "etc",
    "Frameworks",
];

/// Directories older versions of zerobrew linked. Still unlinked, so those
/// links are cleaned up on uninstall and upgrade.
const LEGACY_LINK_DIRS: &[&str] = &["libexec"];

/// How a directory inside a keg is linked into the prefix, following
/// Homebrew's `Keg#link` rules so the two tools produce the same prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirMode {
    /// Not linked at all, such as a subdirectory of `bin`.
    Skip,
    /// A real directory is created and its contents linked one by one. Used
    /// where several kegs share a directory, like `lib/pkgconfig`.
    Mkpath,
    /// The directory itself becomes one symlink, like `include/lzma`.
    Link,
}

/// Directories under `share` that several kegs populate, so they're created
/// rather than linked. Homebrew's `SHARE_PATHS`.
const SHARED_SHARE_DIRS: &[&str] = &[
    "aclocal",
    "cps",
    "doc",
    "info",
    "java",
    "locale",
    "man",
    "man/man1",
    "man/man2",
    "man/man3",
    "man/man4",
    "man/man5",
    "man/man6",
    "man/man7",
    "man/man8",
    "man/cat1",
    "man/cat2",
    "man/cat3",
    "man/cat4",
    "man/cat5",
    "man/cat6",
    "man/cat7",
    "man/cat8",
    "applications",
    "gnome",
    "gnome/help",
    "icons",
    "mime",
    "mime/packages",
    "mime-info",
    "pixmaps",
    "postgresql",
    "sounds",
];

/// Directories under `lib` that several kegs populate.
const SHARED_LIB_DIRS: &[&str] = &["cps", "pkgconfig", "cmake", "dtrace", "ghc", "php"];

/// Directories under `lib` whose name starts with one of these are shared too:
/// language module trees like `python3.13/site-packages`.
const SHARED_LIB_DIR_PREFIXES: &[&str] = &[
    "gdk-pixbuf",
    "gio",
    "lua",
    "mecab",
    "node",
    "ocaml",
    "perl5",
    "postgresql@",
    "pypy",
    "python2.",
    "python3.",
    "R",
    "ruby",
];

/// Whether `rel` is, or lies inside, a `locale/<lang>` or `man/<lang>`
/// directory, which many kegs share. Homebrew's `LOCALEDIR_RX`, which is
/// unanchored, so `locale/de/LC_MESSAGES` counts as well as `locale/de`.
fn is_locale_dir(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts
        .windows(2)
        .any(|pair| (pair[0] == "locale" || pair[0] == "man") && is_locale_name(pair[1]))
}

/// Homebrew's pattern is `(?:[a-z]{2}|C|POSIX)(?:_[A-Z]{2})?...` with no end
/// anchor, so only the start of the name decides: two lowercase letters, `C`
/// or `POSIX`. `sr@latin`, `en_US.UTF-8` and `english` all qualify.
fn is_locale_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    name.starts_with('C')
        || name.starts_with("POSIX")
        || (bytes.len() >= 2 && bytes[..2].iter().all(u8::is_ascii_lowercase))
}

/// How Homebrew links the directory at `rel` inside the keg's `top` directory.
fn dir_mode(top: &str, rel: &str) -> DirMode {
    let first = rel.split('/').next().unwrap_or(rel);
    // Application bundles are never linked, whatever directory they're in.
    if rel.ends_with(".app") {
        return DirMode::Skip;
    }
    match top {
        "etc" => DirMode::Mkpath,
        "bin" | "sbin" => DirMode::Skip,
        "include" if first.starts_with("postgresql@") => DirMode::Mkpath,
        "include" => DirMode::Link,
        "share"
            if SHARED_SHARE_DIRS.contains(&rel)
                || is_locale_dir(rel)
                || first == "icons"
                || first.starts_with("zsh")
                || first.starts_with("fish")
                || first.starts_with("pwsh")
                || first == "lua"
                || first == "guile"
                || first.starts_with("postgresql@")
                || first.starts_with("pypy") =>
        {
            DirMode::Mkpath
        }
        "share" => DirMode::Link,
        "lib"
            if SHARED_LIB_DIRS.contains(&rel)
                || SHARED_LIB_DIR_PREFIXES.iter().any(|p| rel.starts_with(p)) =>
        {
            DirMode::Mkpath
        }
        "lib" => DirMode::Link,
        // Homebrew's `[^/]*\.framework(/Versions)?$`: the bundle and its
        // `Versions` are created so several kegs can link a version into one
        // framework. Unlinking removes them only once they're empty.
        "Frameworks"
            if rel.ends_with(".framework")
                || rel
                    .strip_suffix("/Versions")
                    .is_some_and(|bundle| bundle.ends_with(".framework")) =>
        {
            DirMode::Mkpath
        }
        "Frameworks" => DirMode::Link,
        _ => DirMode::Mkpath,
    }
}

/// Files Homebrew leaves out of the prefix: generated caches that every keg
/// ships its own copy of.
fn is_skipped_file(top: &str, rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name == ".DS_Store"
        || (top == "lib" && rel == "charset.alias")
        || (top == "share" && rel == "locale/locale.alias")
        || (top == "share" && rel.starts_with("icons/") && name == "icon-theme.cache")
        || (rel.contains("/site-packages/") && (name.ends_with(".pyc") || name.ends_with(".pyo")))
}

pub struct Linker {
    prefix: PathBuf,
    bin_dir: PathBuf,
    opt_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct LinkedFile {
    pub link_path: PathBuf,
    pub target_path: PathBuf,
}

fn keg_name_from_path(path: &Path) -> Option<String> {
    let components: Vec<_> = path.components().collect();
    for (i, c) in components.iter().enumerate() {
        if let Component::Normal(s) = c
            && s.eq_ignore_ascii_case("cellar")
            && let Some(Component::Normal(name)) = components.get(i + 1)
        {
            return name.to_str().map(String::from);
        }
    }
    None
}

/// Strip `.` and resolve `..` components without touching the filesystem, so
/// dangling symlink targets can still be attributed to a keg.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Read the symlink at `dst` and resolve a relative target against its parent
/// directory. Returns `None` when `dst` is not a symlink.
fn resolve_link_target(dst: &Path) -> Option<PathBuf> {
    let target = fs::read_link(dst).ok()?;
    Some(if target.is_relative() {
        dst.parent().unwrap_or(Path::new("")).join(&target)
    } else {
        target
    })
}

fn keg_name_from_symlink(dst: &Path) -> Option<String> {
    let resolved = resolve_link_target(dst)?;
    match fs::canonicalize(&resolved) {
        Ok(canonical) => keg_name_from_path(&canonical),
        // Dangling link (e.g. the keg it pointed into was removed): the
        // target path still identifies the owning keg.
        Err(_) => keg_name_from_path(&normalize_lexically(&resolved)),
    }
}

/// Homebrew's `Find.prune if resolved_src == dst`: a keg entry that is a
/// symlink to the very path it would be linked at is nothing to link. llvm
/// ships `etc/clang -> ../../../../etc/clang` so its config directory lives
/// in the prefix; following it would find the files already there and
/// report each as conflicting with itself. The same applies to a link into
/// another keg's `opt` at the same relative path, which split formulae like
/// llvm and flang use.
fn links_to_destination(src: &Path, dst: &Path, top: &str, rel: &str) -> bool {
    let Some(target) = resolve_link_target(src) else {
        return false;
    };
    let target = normalize_lexically(&target);
    if target == normalize_lexically(dst) {
        return true;
    }
    if let (Ok(a), Ok(b)) = (fs::canonicalize(&target), fs::canonicalize(dst))
        && a == b
    {
        return true;
    }
    let suffix = Path::new(top).join(rel);
    if !target.ends_with(&suffix) {
        return false;
    }
    let mut above = target.as_path();
    for _ in 0..suffix.components().count() {
        above = above.parent().unwrap_or(Path::new(""));
    }
    above
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "opt")
}

/// Whether the symlink at `dst` may be silently replaced by a link to `src`.
///
/// Regression guard for #331 (https://github.com/zerobrewhq/zerobrew/issues/331):
/// upgrades and reinstalls used to report the previous version's symlinks as
/// conflicts "belonging to" the formula itself, leaving the prefix pointing at
/// the old keg. A link is replaceable when it belongs to another version of
/// the same keg, or when its target no longer exists (dead links block fresh
/// installs but protect nothing).
fn can_replace_existing_link(src: &Path, dst: &Path) -> bool {
    let Some(resolved) = resolve_link_target(dst) else {
        return false;
    };
    if !resolved.exists() {
        return true;
    }
    match (keg_name_from_symlink(dst), keg_name_from_path(src)) {
        (Some(old_owner), Some(new_owner)) => old_owner == new_owner,
        _ => false,
    }
}

impl Linker {
    pub fn new(prefix: &Path) -> io::Result<Self> {
        let bin_dir = prefix.join("bin");
        let opt_dir = prefix.join("opt");
        fs::create_dir_all(&bin_dir)?;
        fs::create_dir_all(&opt_dir)?;

        // `Frameworks` is created when a keg first links into it, so Linux
        // prefixes don't get an empty one.
        for dir in LINK_DIRS {
            if *dir != "bin" && *dir != "Frameworks" {
                fs::create_dir_all(prefix.join(dir))?;
            }
        }

        Ok(Self {
            prefix: prefix.to_path_buf(),
            bin_dir,
            opt_dir,
        })
    }

    /// Pre-flight check: scan all destinations for conflicts without creating any symlinks.
    /// Returns Ok(()) if no conflicts, or Err(LinkConflict) with all conflicts collected.
    pub fn check_conflicts(&self, keg_path: &Path) -> Result<(), Error> {
        let mut conflicts = Vec::new();
        for dir_name in LINK_DIRS {
            let src_dir = keg_path.join(dir_name);
            let dst_dir = self.prefix.join(dir_name);
            if src_dir.exists() {
                Self::collect_conflicts(&src_dir, &dst_dir, dir_name, "", &mut conflicts);
            }
        }
        if conflicts.is_empty() {
            Ok(())
        } else {
            Err(Error::LinkConflict { conflicts })
        }
    }

    fn collect_conflicts(
        src: &Path,
        dst: &Path,
        top: &str,
        rel: &str,
        conflicts: &mut Vec<ConflictedLink>,
    ) {
        let entries = match fs::read_dir(src) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();

            let src_path = entry.path();
            let dst_path = dst.join(&file_name);
            let entry_rel = if rel.is_empty() {
                file_name.to_string_lossy().into_owned()
            } else {
                format!("{rel}/{}", file_name.to_string_lossy())
            };

            if links_to_destination(&src_path, &dst_path, top, &entry_rel) {
                continue;
            }

            // Use src_path.is_dir() which follows symlinks, so that keg entries
            // like `man -> ../gnuman` (symlinks to directories) are treated as dirs.
            if src_path.is_dir() {
                if dir_mode(top, &entry_rel) == DirMode::Skip {
                    continue;
                }
                // A plain file where a directory or directory link would go.
                if dst_path.is_file() {
                    conflicts.push(ConflictedLink {
                        path: dst_path,
                        owned_by: None,
                    });
                    continue;
                }
                // When the destination is a symlink to a directory, actual linking will
                // expand it into individual file symlinks. Check the expanded contents.
                if dst_path.symlink_metadata().is_ok()
                    && dst_path.is_symlink()
                    && let Ok(old_target) = fs::read_link(&dst_path)
                {
                    let resolved = if old_target.is_relative() {
                        dst_path.parent().unwrap_or(Path::new("")).join(&old_target)
                    } else {
                        old_target
                    };
                    Self::collect_conflicts_merged(
                        &src_path, &resolved, &dst_path, top, &entry_rel, conflicts,
                    );
                    continue;
                }
                Self::collect_conflicts(&src_path, &dst_path, top, &entry_rel, conflicts);
                continue;
            }

            if is_skipped_file(top, &entry_rel) {
                continue;
            }

            if dst_path.symlink_metadata().is_ok() {
                if let Ok(target) = fs::read_link(&dst_path) {
                    let resolved = if target.is_relative() {
                        dst_path.parent().unwrap_or(Path::new("")).join(&target)
                    } else {
                        target
                    };
                    if fs::canonicalize(&resolved).ok() == fs::canonicalize(&src_path).ok() {
                        continue;
                    }
                    if can_replace_existing_link(&src_path, &dst_path) {
                        continue;
                    }
                }
                conflicts.push(ConflictedLink {
                    path: dst_path.clone(),
                    owned_by: keg_name_from_symlink(&dst_path),
                });
            } else if dst_path.exists() {
                conflicts.push(ConflictedLink {
                    path: dst_path,
                    owned_by: None,
                });
            }
        }
    }

    /// Check for conflicts when a directory symlink will be expanded into file-level links.
    /// `src` is the new keg's directory, `old_target` is where the existing symlink points,
    /// and `dst` is the prefix directory that will be created.
    fn collect_conflicts_merged(
        src: &Path,
        old_target: &Path,
        dst: &Path,
        top: &str,
        rel: &str,
        conflicts: &mut Vec<ConflictedLink>,
    ) {
        let new_entries = match fs::read_dir(src) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in new_entries.flatten() {
            let file_name = entry.file_name();

            let src_path = entry.path();
            let matching_old = old_target.join(&file_name);
            let dst_path = dst.join(&file_name);
            let entry_rel = format!("{rel}/{}", file_name.to_string_lossy());

            if src_path.is_dir() {
                if matching_old.exists() {
                    Self::collect_conflicts_merged(
                        &src_path,
                        &matching_old,
                        &dst_path,
                        top,
                        &entry_rel,
                        conflicts,
                    );
                } else {
                    Self::collect_conflicts(&src_path, &dst_path, top, &entry_rel, conflicts);
                }
                continue;
            }

            if is_skipped_file(top, &entry_rel) {
                continue;
            }

            if matching_old.exists()
                && fs::canonicalize(&matching_old).ok() != fs::canonicalize(&src_path).ok()
            {
                // Another version of the same keg (upgrade through a legacy
                // whole-directory symlink) will be replaced during linking.
                let old_owner = fs::canonicalize(&matching_old)
                    .ok()
                    .and_then(|p| keg_name_from_path(&p));
                if old_owner.is_some() && old_owner == keg_name_from_path(&src_path) {
                    continue;
                }
                conflicts.push(ConflictedLink {
                    path: dst_path,
                    owned_by: keg_name_from_symlink(dst).or_else(|| keg_name_from_path(old_target)),
                });
            }
        }
    }

    pub fn link_keg(&self, keg_path: &Path) -> Result<Vec<LinkedFile>, Error> {
        self.check_conflicts(keg_path)?;
        self.link_opt(keg_path, &[])?;
        let mut linked = Vec::new();
        for dir_name in LINK_DIRS {
            let src_dir = keg_path.join(dir_name);
            let dst_dir = self.prefix.join(dir_name);
            if src_dir.exists() {
                linked.extend(Self::link_recursive(&src_dir, &dst_dir, dir_name, "")?);
            }
        }
        Ok(linked)
    }

    /// Link the contents of `src`, a directory `rel` below the keg's `top`
    /// directory, into `dst`.
    ///
    /// Directories follow Homebrew's rules (see [`dir_mode`]): most become a
    /// single symlink, shared ones are created and filled one entry at a time.
    /// Where the prefix already has a real directory, or another keg's
    /// directory symlink, the contents are merged file by file instead. Homebrew
    /// reports the latter as a conflict; zerobrew keeps both kegs usable.
    fn link_recursive(
        src: &Path,
        dst: &Path,
        top: &str,
        rel: &str,
    ) -> Result<Vec<LinkedFile>, Error> {
        let mut linked = Vec::new();
        if !dst.exists() {
            fs::create_dir_all(dst).map_err(Error::store("failed to create directory"))?;
        }

        for entry in fs::read_dir(src).map_err(Error::store("failed to read directory"))? {
            let entry = entry.map_err(Error::store("failed to read directory entry"))?;
            let file_name = entry.file_name();

            let src_path = entry.path();
            let dst_path = dst.join(&file_name);
            let entry_rel = if rel.is_empty() {
                file_name.to_string_lossy().into_owned()
            } else {
                format!("{rel}/{}", file_name.to_string_lossy())
            };

            if links_to_destination(&src_path, &dst_path, top, &entry_rel) {
                continue;
            }

            // Use src_path.is_dir() which follows symlinks, so that keg entries
            // like `man -> ../gnuman` (symlinks to directories) can be merged
            // into a directory the prefix already has.
            if src_path.is_dir() {
                let mode = dir_mode(top, &entry_rel);
                if mode == DirMode::Skip {
                    continue;
                }
                let dst_meta = dst_path.symlink_metadata().ok();
                let dst_is_symlink = dst_meta
                    .as_ref()
                    .is_some_and(|m| m.file_type().is_symlink());
                let dst_is_dir = dst_meta.as_ref().is_some_and(|m| m.is_dir());

                if dst_is_symlink {
                    let target = fs::read_link(&dst_path)
                        .map_err(Error::store("failed to read symlink target"))?;
                    let old_target = if target.is_relative() {
                        dst_path.parent().unwrap_or(Path::new("")).join(&target)
                    } else {
                        target
                    };
                    if fs::canonicalize(&old_target).ok() == fs::canonicalize(&src_path).ok() {
                        // Already linked as a directory.
                        linked.push(LinkedFile {
                            link_path: dst_path,
                            target_path: src_path,
                        });
                        continue;
                    }
                    // Another keg owns this directory: expand its symlink into
                    // file links so both kegs' contents fit.
                    let _ = fs::remove_file(&dst_path);
                    // A dangling directory symlink (e.g. the old keg was
                    // removed) has nothing left to expand.
                    if old_target.exists() {
                        Self::link_recursive(&old_target, &dst_path, top, &entry_rel)?;
                    }
                    linked.extend(Self::link_recursive(&src_path, &dst_path, top, &entry_rel)?);
                    continue;
                }

                // Homebrew links a keg entry that is itself a symlink as is,
                // like Qt's `Frameworks/QtCore.framework -> ../lib/...`.
                if dst_is_dir || (mode == DirMode::Mkpath && !src_path.is_symlink()) {
                    linked.extend(Self::link_recursive(&src_path, &dst_path, top, &entry_rel)?);
                    continue;
                }

                // DirMode::Link
                if dst_meta.is_some() {
                    return Err(Error::LinkConflict {
                        conflicts: vec![ConflictedLink {
                            path: dst_path,
                            owned_by: None,
                        }],
                    });
                }
                #[cfg(unix)]
                std::os::unix::fs::symlink(&src_path, &dst_path)
                    .map_err(Error::store("failed to create symlink"))?;
                linked.push(LinkedFile {
                    link_path: dst_path,
                    target_path: src_path,
                });
                continue;
            }

            if is_skipped_file(top, &entry_rel) {
                continue;
            }

            if dst_path.symlink_metadata().is_ok() {
                if let Ok(target) = fs::read_link(&dst_path) {
                    let resolved = if target.is_relative() {
                        dst_path.parent().unwrap_or(Path::new("")).join(&target)
                    } else {
                        target
                    };
                    if fs::canonicalize(&resolved).ok() == fs::canonicalize(&src_path).ok() {
                        if resolved.exists() {
                            linked.push(LinkedFile {
                                link_path: dst_path,
                                target_path: src_path,
                            });
                            continue;
                        } else {
                            let _ = fs::remove_file(&dst_path);
                        }
                    } else if can_replace_existing_link(&src_path, &dst_path) {
                        let _ = fs::remove_file(&dst_path);
                    } else {
                        return Err(Error::LinkConflict {
                            conflicts: vec![ConflictedLink {
                                path: dst_path.clone(),
                                owned_by: keg_name_from_symlink(&dst_path),
                            }],
                        });
                    }
                } else {
                    return Err(Error::LinkConflict {
                        conflicts: vec![ConflictedLink {
                            path: dst_path,
                            owned_by: None,
                        }],
                    });
                }
            } else if dst_path.exists() {
                return Err(Error::LinkConflict {
                    conflicts: vec![ConflictedLink {
                        path: dst_path,
                        owned_by: None,
                    }],
                });
            }

            #[cfg(unix)]
            std::os::unix::fs::symlink(&src_path, &dst_path)
                .map_err(Error::store("failed to create symlink"))?;
            linked.push(LinkedFile {
                link_path: dst_path,
                target_path: src_path,
            });
        }
        Ok(linked)
    }

    pub fn unlink_keg(&self, keg_path: &Path) -> Result<Vec<PathBuf>, Error> {
        self.unlink_opt(keg_path)?;
        let mut unlinked = Vec::new();
        for dir_name in LINK_DIRS.iter().chain(LEGACY_LINK_DIRS) {
            let src_dir = keg_path.join(dir_name);
            let dst_dir = self.prefix.join(dir_name);
            if src_dir.exists() {
                unlinked.extend(Self::unlink_recursive(&src_dir, &dst_dir)?);
            }
        }
        Ok(unlinked)
    }

    pub fn collect_linked_files(&self, keg_path: &Path) -> Result<Vec<LinkedFile>, Error> {
        let mut linked = Vec::new();
        for dir_name in LINK_DIRS.iter().chain(LEGACY_LINK_DIRS) {
            let src_dir = keg_path.join(dir_name);
            let dst_dir = self.prefix.join(dir_name);
            if src_dir.exists() {
                linked.extend(Self::collect_linked_recursive(&src_dir, &dst_dir)?);
            }
        }
        Ok(linked)
    }

    fn unlink_recursive(src: &Path, dst: &Path) -> Result<Vec<PathBuf>, Error> {
        let mut unlinked = Vec::new();
        if !src.exists() || !dst.exists() {
            return Ok(unlinked);
        }
        for entry in fs::read_dir(src).map_err(Error::store("failed to read directory"))? {
            let entry = entry.map_err(Error::store("failed to read directory entry"))?;
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());

            if src_path.is_dir() && dst_path.is_dir() && !dst_path.is_symlink() {
                unlinked.extend(Self::unlink_recursive(&src_path, &dst_path)?);
                if let Ok(mut entries) = fs::read_dir(&dst_path)
                    && entries.next().is_none()
                {
                    let _ = fs::remove_dir(&dst_path);
                }
                continue;
            }

            if let Ok(target) = fs::read_link(&dst_path) {
                let resolved = if target.is_relative() {
                    dst_path.parent().unwrap_or(Path::new("")).join(&target)
                } else {
                    target
                };
                if fs::canonicalize(&resolved).ok() == fs::canonicalize(&src_path).ok() {
                    let _ = fs::remove_file(&dst_path);
                    unlinked.push(dst_path);
                }
            }
        }
        Ok(unlinked)
    }

    fn collect_linked_recursive(src: &Path, dst: &Path) -> Result<Vec<LinkedFile>, Error> {
        let mut linked = Vec::new();
        if !src.exists() || !dst.exists() {
            return Ok(linked);
        }
        for entry in fs::read_dir(src).map_err(Error::store("failed to read directory"))? {
            let entry = entry.map_err(Error::store("failed to read directory entry"))?;
            let file_name = entry.file_name();

            let src_path = entry.path();
            let dst_path = dst.join(file_name);

            if src_path.is_dir() && dst_path.is_dir() && !dst_path.is_symlink() {
                linked.extend(Self::collect_linked_recursive(&src_path, &dst_path)?);
                continue;
            }

            if let Ok(target) = fs::read_link(&dst_path) {
                let resolved = if target.is_relative() {
                    dst_path.parent().unwrap_or(Path::new("")).join(&target)
                } else {
                    target
                };
                if fs::canonicalize(&resolved).ok() == fs::canonicalize(&src_path).ok() {
                    linked.push(LinkedFile {
                        link_path: dst_path,
                        target_path: src_path,
                    });
                }
            }
        }
        Ok(linked)
    }

    /// Remove every `opt/` entry that points at this keg: its own name and
    /// any alias or old name it was linked under.
    fn unlink_opt(&self, keg_path: &Path) -> Result<(), Error> {
        // A keg that no longer exists has no links to find; dangling links
        // would all "match" an unresolvable path.
        let Ok(keg) = fs::canonicalize(keg_path) else {
            return Ok(());
        };
        let Ok(entries) = fs::read_dir(&self.opt_dir) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let opt_link = entry.path();
            if let Ok(target) = fs::read_link(&opt_link) {
                let resolved = if target.is_relative() {
                    opt_link.parent().unwrap_or(Path::new("")).join(&target)
                } else {
                    target
                };
                if fs::canonicalize(&resolved).is_ok_and(|p| p == keg) {
                    let _ = fs::remove_file(&opt_link);
                }
            }
        }
        Ok(())
    }

    /// Link the keg under `opt/<name>` and, as Homebrew does, under each of
    /// its aliases and old names, so `opt/pkg-config` reaches `pkgconf`.
    pub fn link_opt(&self, keg_path: &Path, aliases: &[String]) -> Result<(), Error> {
        let name = keg_path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::StoreCorruption {
                message: "invalid keg path".into(),
            })?;
        self.link_opt_name(keg_path, name)?;
        for alias in aliases {
            if alias != name {
                self.link_opt_name(keg_path, alias)?;
            }
        }
        Ok(())
    }

    fn link_opt_name(&self, keg_path: &Path, name: &str) -> Result<(), Error> {
        // Names come from formula JSON; only a plain file name may be joined
        // under opt/, never a path.
        let mut components = Path::new(name).components();
        if !matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Err(Error::StoreCorruption {
                message: format!("invalid opt link name: {name:?}"),
            });
        }
        let opt_link = self.opt_dir.join(name);
        if opt_link.symlink_metadata().is_ok() {
            if let Ok(target) = fs::read_link(&opt_link) {
                let resolved = if target.is_relative() {
                    opt_link.parent().unwrap_or(Path::new("")).join(&target)
                } else {
                    target
                };
                if fs::canonicalize(&resolved).ok() == fs::canonicalize(keg_path).ok() {
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&opt_link);
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(keg_path, &opt_link)
            .map_err(Error::store("failed to create opt symlink"))?;
        Ok(())
    }

    pub fn is_linked(&self, keg_path: &Path) -> bool {
        let keg_bin = keg_path.join("bin");
        if !keg_bin.exists() {
            return false;
        }
        if let Ok(entries) = fs::read_dir(&keg_bin) {
            for entry in entries.flatten() {
                let dst_path = self.bin_dir.join(entry.file_name());
                if let Ok(target) = fs::read_link(&dst_path) {
                    let resolved = if target.is_relative() {
                        dst_path.parent().unwrap_or(Path::new("")).join(&target)
                    } else {
                        target
                    };
                    if fs::canonicalize(&resolved).ok() == fs::canonicalize(entry.path()).ok() {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn setup_keg(tmp: &TempDir, name: &str) -> PathBuf {
        let keg_path = tmp.path().join("cellar").join(name).join("1.0.0");
        let bin_dir = keg_path.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join(name);
        fs::write(&exe, b"hi").unwrap();
        fs::set_permissions(&exe, PermissionsExt::from_mode(0o755)).unwrap();
        keg_path
    }

    #[test]
    fn links_executables_to_bin() {
        let tmp = TempDir::new().unwrap();
        let keg = setup_keg(&tmp, "foo");
        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg).unwrap();
        assert!(tmp.path().join("bin/foo").exists());
    }

    /// llvm's keg has `etc/clang -> ../../../../etc/clang`, pointing at the
    /// prefix directory its bottle config was copied into. Following it
    /// used to report `etc/clang/.keepme` as conflicting with itself. See
    /// https://github.com/zerobrewhq/zerobrew/issues/188
    #[test]
    fn skips_a_keg_entry_that_links_back_to_its_destination() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let keg = prefix.join("cellar/llvm/23.1.2");
        fs::create_dir_all(keg.join("etc")).unwrap();
        fs::create_dir_all(prefix.join("etc/clang")).unwrap();
        fs::write(prefix.join("etc/clang/.keepme"), b"").unwrap();
        std::os::unix::fs::symlink("../../../../etc/clang", keg.join("etc/clang")).unwrap();

        let linker = Linker::new(prefix).unwrap();
        linker.check_conflicts(&keg).unwrap();
        let linked = linker.link_keg(&keg).unwrap();

        assert!(
            linked
                .iter()
                .all(|f| !f.link_path.starts_with(prefix.join("etc/clang")))
        );
        assert!(prefix.join("etc/clang").is_dir() && !prefix.join("etc/clang").is_symlink());
        assert!(prefix.join("etc/clang/.keepme").is_file());
        let entries: Vec<_> = fs::read_dir(prefix.join("etc/clang"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1);
    }

    /// Split formulae link into a sibling keg's `opt` at the same relative
    /// path; Homebrew leaves those alone and so do we.
    #[test]
    fn skips_links_into_another_keg_at_the_same_path() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let keg = prefix.join("cellar/llvm/23.1.2");
        fs::create_dir_all(keg.join("bin")).unwrap();
        std::os::unix::fs::symlink(prefix.join("opt/flang/bin/flang"), keg.join("bin/flang"))
            .unwrap();
        fs::write(keg.join("bin/clang"), b"clang").unwrap();

        let linker = Linker::new(prefix).unwrap();
        linker.link_keg(&keg).unwrap();

        assert!(prefix.join("bin/clang").is_symlink());
        assert!(prefix.join("bin/flang").symlink_metadata().is_err());
    }

    #[test]
    fn links_sbin() {
        let tmp = TempDir::new().unwrap();
        let keg = tmp.path().join("cellar/php/8.5.11");
        fs::create_dir_all(keg.join("sbin")).unwrap();
        fs::write(keg.join("sbin/php-fpm"), b"php-fpm").unwrap();

        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg).unwrap();

        assert!(tmp.path().join("sbin/php-fpm").is_symlink());
    }

    /// A keg shaped like a python@3.x bottle's `Frameworks/Python.framework`.
    /// The default Python also ships the bundle's top-level links and
    /// `Versions/Current`; the other versions remove them so they can share
    /// the framework.
    fn setup_framework_keg(tmp: &TempDir, version: &str, with_top_links: bool) -> PathBuf {
        let keg = tmp
            .path()
            .join(format!("cellar/python@{version}/{version}.0"));
        let framework = keg.join("Frameworks/Python.framework");
        let versioned = framework.join("Versions").join(version);
        fs::create_dir_all(versioned.join("Headers")).unwrap();
        fs::write(versioned.join("Python"), version).unwrap();
        fs::write(versioned.join("Headers/Python.h"), version).unwrap();
        if with_top_links {
            std::os::unix::fs::symlink(version, framework.join("Versions/Current")).unwrap();
            std::os::unix::fs::symlink("Versions/Current/Python", framework.join("Python"))
                .unwrap();
            std::os::unix::fs::symlink("Versions/Current/Headers", framework.join("Headers"))
                .unwrap();
        }
        keg
    }

    /// Homebrew creates `Foo.framework` and `Foo.framework/Versions` and links
    /// everything below them. See
    /// https://github.com/zerobrewhq/zerobrew/issues/414
    #[test]
    fn links_frameworks() {
        let tmp = TempDir::new().unwrap();
        let keg = setup_framework_keg(&tmp, "3.13", true);
        let linker = Linker::new(tmp.path()).unwrap();
        assert!(!tmp.path().join("Frameworks").exists());
        linker.link_keg(&keg).unwrap();

        let framework = tmp.path().join("Frameworks/Python.framework");
        for dir in [&framework, &framework.join("Versions")] {
            assert!(dir.is_dir() && !dir.is_symlink(), "{}", dir.display());
        }
        for link in ["Versions/3.13", "Versions/Current", "Python", "Headers"] {
            assert!(framework.join(link).is_symlink(), "{link}");
        }
        assert_eq!(fs::read(framework.join("Python")).unwrap(), b"3.13");
        assert!(framework.join("Headers/Python.h").is_file());

        linker.unlink_keg(&keg).unwrap();
        assert!(!framework.exists());
    }

    #[test]
    fn unlinking_one_keg_leaves_a_shared_framework_intact() {
        let tmp = TempDir::new().unwrap();
        let default_keg = setup_framework_keg(&tmp, "3.13", true);
        let other_keg = setup_framework_keg(&tmp, "3.12", false);
        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&default_keg).unwrap();
        linker.link_keg(&other_keg).unwrap();

        let framework = tmp.path().join("Frameworks/Python.framework");
        assert!(framework.join("Versions/3.13").is_symlink());
        assert!(framework.join("Versions/3.12").is_symlink());

        linker.unlink_keg(&default_keg).unwrap();
        for gone in ["Versions/3.13", "Versions/Current", "Python", "Headers"] {
            assert!(framework.join(gone).symlink_metadata().is_err(), "{gone}");
        }
        assert_eq!(
            fs::read(framework.join("Versions/3.12/Python")).unwrap(),
            b"3.12"
        );

        linker.unlink_keg(&other_keg).unwrap();
        assert!(!framework.exists());
    }

    /// Qt bottles ship `Frameworks/QtCore.framework -> ../lib/QtCore.framework`.
    /// Homebrew links a symlinked entry as is, so the prefix gets one link
    /// rather than a `QtCore.framework` directory filled with links.
    #[test]
    fn links_a_symlinked_framework_as_one_link() {
        let tmp = TempDir::new().unwrap();
        let keg = tmp.path().join("cellar/qtbase/6.10.0");
        let lib_framework = keg.join("lib/QtCore.framework");
        fs::create_dir_all(lib_framework.join("Versions/A/Headers")).unwrap();
        fs::write(lib_framework.join("Versions/A/QtCore"), "qt").unwrap();
        std::os::unix::fs::symlink("A", lib_framework.join("Versions/Current")).unwrap();
        std::os::unix::fs::symlink("Versions/Current/QtCore", lib_framework.join("QtCore"))
            .unwrap();
        fs::create_dir_all(keg.join("Frameworks")).unwrap();
        std::os::unix::fs::symlink(
            "../lib/QtCore.framework",
            keg.join("Frameworks/QtCore.framework"),
        )
        .unwrap();

        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg).unwrap();

        let framework = tmp.path().join("Frameworks/QtCore.framework");
        assert!(framework.is_symlink());
        assert_eq!(
            fs::read_link(&framework).unwrap(),
            keg.join("Frameworks/QtCore.framework")
        );
        assert_eq!(fs::read(framework.join("QtCore")).unwrap(), b"qt");

        linker.unlink_keg(&keg).unwrap();
        assert!(framework.symlink_metadata().is_err());
    }

    /// Homebrew links `include/<pkg>` and `share/doc/<pkg>` as one symlink
    /// each, and creates shared directories like `lib/pkgconfig` and
    /// `share/man/man1` as real directories. See
    /// https://github.com/zerobrewhq/zerobrew/issues/423
    #[test]
    fn links_directories_the_way_homebrew_does() {
        let tmp = TempDir::new().unwrap();
        let keg = tmp.path().join("cellar/xz/5.8.4");
        for dir in [
            "include/lzma",
            "lib/pkgconfig",
            "share/doc/xz",
            "share/man/man1",
            "share/locale/de/LC_MESSAGES",
            "etc/xz",
        ] {
            fs::create_dir_all(keg.join(dir)).unwrap();
        }
        fs::write(keg.join("include/lzma.h"), b"h").unwrap();
        fs::write(keg.join("include/lzma/base.h"), b"h").unwrap();
        fs::write(keg.join("lib/pkgconfig/liblzma.pc"), b"pc").unwrap();
        fs::write(keg.join("share/doc/xz/README"), b"doc").unwrap();
        fs::write(keg.join("share/man/man1/xz.1"), b"man").unwrap();
        fs::write(keg.join("share/locale/de/LC_MESSAGES/xz.mo"), b"mo").unwrap();
        fs::write(keg.join("etc/xz/xz.conf"), b"conf").unwrap();

        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg).unwrap();

        let prefix = tmp.path();
        // Whole directories.
        assert!(prefix.join("include/lzma").is_symlink());
        assert!(prefix.join("share/doc/xz").is_symlink());
        assert!(prefix.join("include/lzma/base.h").exists());
        // Shared directories are real, with their files linked.
        for dir in [
            "include",
            "lib/pkgconfig",
            "share/doc",
            "share/man/man1",
            "share/locale/de",
            "etc/xz",
        ] {
            let dir = prefix.join(dir);
            assert!(
                dir.is_dir() && !dir.is_symlink(),
                "{} should be a real directory",
                dir.display()
            );
        }
        assert!(prefix.join("include/lzma.h").is_symlink());
        assert!(prefix.join("lib/pkgconfig/liblzma.pc").is_symlink());
        assert!(prefix.join("share/man/man1/xz.1").is_symlink());
        assert!(prefix.join("etc/xz/xz.conf").is_symlink());
        assert!(
            prefix
                .join("share/locale/de/LC_MESSAGES/xz.mo")
                .is_symlink()
        );

        linker.unlink_keg(&keg).unwrap();
        assert!(!prefix.join("include/lzma").exists());
        assert!(!prefix.join("share/doc/xz").exists());
        assert!(!prefix.join("lib/pkgconfig/liblzma.pc").exists());
    }

    #[test]
    fn skips_bin_subdirectories_and_generated_caches() {
        let tmp = TempDir::new().unwrap();
        let keg = tmp.path().join("cellar/foo/1.0");
        fs::create_dir_all(keg.join("bin/helpers")).unwrap();
        fs::write(keg.join("bin/foo"), b"foo").unwrap();
        fs::write(keg.join("bin/helpers/foo-helper"), b"helper").unwrap();
        fs::create_dir_all(keg.join("lib")).unwrap();
        fs::write(keg.join("lib/charset.alias"), b"alias").unwrap();
        fs::write(keg.join("lib/libfoo.dylib"), b"lib").unwrap();
        fs::create_dir_all(keg.join("share/locale")).unwrap();
        fs::write(keg.join("share/locale/locale.alias"), b"alias").unwrap();

        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg).unwrap();

        assert!(tmp.path().join("bin/foo").is_symlink());
        assert!(!tmp.path().join("bin/helpers").exists());
        assert!(tmp.path().join("lib/libfoo.dylib").is_symlink());
        assert!(!tmp.path().join("lib/charset.alias").exists());
        assert!(!tmp.path().join("share/locale/locale.alias").exists());
    }

    #[test]
    fn opt_links_aliases_and_old_names() {
        let tmp = TempDir::new().unwrap();
        let keg = setup_keg(&tmp, "pkgconf");
        let linker = Linker::new(tmp.path()).unwrap();
        linker
            .link_opt(&keg, &["pkg-config".to_string(), "pkgconfig".to_string()])
            .unwrap();

        for name in ["pkgconf", "pkg-config", "pkgconfig"] {
            let link = tmp.path().join("opt").join(name);
            assert_eq!(
                fs::canonicalize(&link).unwrap(),
                fs::canonicalize(&keg).unwrap()
            );
        }

        linker.unlink_keg(&keg).unwrap();
        for name in ["pkgconf", "pkg-config", "pkgconfig"] {
            assert!(
                tmp.path()
                    .join("opt")
                    .join(name)
                    .symlink_metadata()
                    .is_err()
            );
        }
    }

    #[test]
    fn opt_rejects_alias_names_that_are_paths() {
        let tmp = TempDir::new().unwrap();
        let keg = setup_keg(&tmp, "foo");
        let linker = Linker::new(tmp.path()).unwrap();
        for bad in ["../bin/tool", "/etc/passwd", "a/b", ".."] {
            assert!(linker.link_opt(&keg, &[bad.to_string()]).is_err(), "{bad}");
        }
        assert!(tmp.path().join("bin/tool").symlink_metadata().is_err());
    }

    #[test]
    fn unlink_opt_leaves_other_dangling_links_alone() {
        let tmp = TempDir::new().unwrap();
        let linker = Linker::new(tmp.path()).unwrap();
        let dangling = tmp.path().join("opt/gone");
        std::os::unix::fs::symlink(tmp.path().join("cellar/gone/1.0"), &dangling).unwrap();

        let missing_keg = tmp.path().join("cellar/other/1.0");
        linker.unlink_keg(&missing_keg).unwrap();
        assert!(dangling.symlink_metadata().is_ok());
    }

    #[test]
    fn skips_app_bundles_and_leaves_skipped_destinations_alone() {
        let tmp = TempDir::new().unwrap();
        let keg = tmp.path().join("cellar/foo/1.0");
        fs::create_dir_all(keg.join("share/applications/Foo.app/Contents")).unwrap();
        fs::write(
            keg.join("share/applications/Foo.app/Contents/Info.plist"),
            b"plist",
        )
        .unwrap();
        fs::create_dir_all(keg.join("bin/helpers")).unwrap();
        fs::write(keg.join("bin/helpers/h"), b"h").unwrap();

        // Something else already owns bin/helpers; a skipped directory must
        // not be merged into or removed.
        let other = tmp.path().join("elsewhere");
        fs::create_dir_all(&other).unwrap();
        fs::create_dir_all(tmp.path().join("bin")).unwrap();
        std::os::unix::fs::symlink(&other, tmp.path().join("bin/helpers")).unwrap();

        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg).unwrap();

        assert!(!tmp.path().join("share/applications/Foo.app").exists());
        let helpers = tmp.path().join("bin/helpers");
        assert!(helpers.is_symlink());
        assert_eq!(fs::read_link(&helpers).unwrap(), other);
    }

    #[test]
    fn locale_dirs_are_recognised() {
        assert!(is_locale_dir("locale/de"));
        assert!(is_locale_dir("locale/pt_BR"));
        assert!(is_locale_dir("locale/sr@latin"));
        assert!(is_locale_dir("locale/en_US.UTF-8"));
        assert!(is_locale_dir("man/de"));
        assert!(is_locale_dir("locale/C"));
        assert!(is_locale_dir("locale/de/LC_MESSAGES"));
        assert!(is_locale_dir("gettext/locale/de"));
        // Homebrew's pattern has no end anchor, so these count too.
        assert!(is_locale_dir("locale/english"));
        assert!(!is_locale_dir("locale/German"));
        assert!(!is_locale_dir("locale/d"));
        assert!(!is_locale_dir("doc/de"));
        assert!(!is_locale_dir("locale"));
    }

    /// A second keg adding to a directory the first keg owns as a symlink
    /// gets the symlink expanded so both sets of files are reachable.
    #[test]
    fn second_keg_merges_into_a_linked_directory() {
        let tmp = TempDir::new().unwrap();
        let keg1 = tmp.path().join("cellar/a/1.0");
        let keg2 = tmp.path().join("cellar/b/1.0");
        fs::create_dir_all(keg1.join("include/shared")).unwrap();
        fs::create_dir_all(keg2.join("include/shared")).unwrap();
        fs::write(keg1.join("include/shared/a.h"), b"a").unwrap();
        fs::write(keg2.join("include/shared/b.h"), b"b").unwrap();

        let linker = Linker::new(tmp.path()).unwrap();
        linker.link_keg(&keg1).unwrap();
        assert!(tmp.path().join("include/shared").is_symlink());
        linker.link_keg(&keg2).unwrap();

        let shared = tmp.path().join("include/shared");
        assert!(shared.is_dir() && !shared.is_symlink());
        assert!(shared.join("a.h").is_symlink());
        assert!(shared.join("b.h").is_symlink());

        linker.unlink_keg(&keg1).unwrap();
        assert!(!shared.join("a.h").exists());
        assert!(shared.join("b.h").exists());
    }

    #[test]
    fn merging_directories_works() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();
        let keg1 = prefix.join("cellar/pkg1/1.0.0");
        fs::create_dir_all(keg1.join("lib/pkgconfig")).unwrap();
        fs::write(keg1.join("lib/pkgconfig/pkg1.pc"), b"").unwrap();
        let keg2 = prefix.join("cellar/pkg2/1.0.0");
        fs::create_dir_all(keg2.join("lib/pkgconfig")).unwrap();
        fs::write(keg2.join("lib/pkgconfig/pkg2.pc"), b"").unwrap();
        linker.link_keg(&keg1).unwrap();
        linker.link_keg(&keg2).unwrap();
        assert!(prefix.join("lib/pkgconfig/pkg1.pc").exists());
        assert!(prefix.join("lib/pkgconfig/pkg2.pc").exists());
    }

    #[test]
    fn does_not_link_libexec() {
        // python@3.13 and python@3.14 both ship libexec/bin/python; linking
        // libexec made the second one conflict with the first.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        for keg in ["Cellar/python@3.13/3.13.15", "Cellar/python@3.14/3.14.7"] {
            let keg = prefix.join(keg);
            fs::create_dir_all(keg.join("libexec/bin")).unwrap();
            fs::write(keg.join("libexec/bin/python"), b"python").unwrap();
            linker.link_keg(&keg).unwrap();
        }

        assert!(!prefix.join("libexec").exists());
    }

    #[test]
    fn unlink_removes_links_into_legacy_libexec() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();
        let keg = prefix.join("Cellar/git/2.52.0");
        fs::create_dir_all(keg.join("libexec/git-core")).unwrap();
        fs::write(keg.join("libexec/git-core/git-remote-https"), b"helper").unwrap();

        // A link left behind by a version of zerobrew that linked libexec.
        let legacy_link = prefix.join("libexec/git-core/git-remote-https");
        fs::create_dir_all(legacy_link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(keg.join("libexec/git-core/git-remote-https"), &legacy_link)
            .unwrap();

        linker.unlink_keg(&keg).unwrap();

        assert!(legacy_link.symlink_metadata().is_err());
    }

    #[test]
    fn check_conflicts_passes_when_clean() {
        let tmp = TempDir::new().unwrap();
        let keg = setup_keg(&tmp, "foo");
        let linker = Linker::new(tmp.path()).unwrap();
        assert!(linker.check_conflicts(&keg).is_ok());
    }

    #[test]
    fn check_conflicts_detects_conflicting_file() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let keg1 = setup_keg(&tmp, "pkg1");
        linker.link_keg(&keg1).unwrap();

        // Create a second keg with a conflicting binary name
        let keg2 = prefix.join("cellar/pkg2/1.0.0");
        let bin2 = keg2.join("bin");
        fs::create_dir_all(&bin2).unwrap();
        fs::write(bin2.join("pkg1"), b"conflict").unwrap();
        fs::set_permissions(bin2.join("pkg1"), PermissionsExt::from_mode(0o755)).unwrap();

        let result = linker.check_conflicts(&keg2);
        assert!(result.is_err());
        if let Err(Error::LinkConflict { conflicts }) = result {
            assert_eq!(conflicts.len(), 1);
            assert!(conflicts[0].path.ends_with("bin/pkg1"));
            assert_eq!(conflicts[0].owned_by.as_deref(), Some("pkg1"));
        }
    }

    #[test]
    fn check_conflicts_collects_all_conflicts() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        // Create keg1 with two binaries
        let keg1 = prefix.join("Cellar/pkg1/1.0.0");
        let bin1 = keg1.join("bin");
        fs::create_dir_all(&bin1).unwrap();
        fs::write(bin1.join("tool-a"), b"a").unwrap();
        fs::write(bin1.join("tool-b"), b"b").unwrap();
        linker.link_keg(&keg1).unwrap();

        // Create keg2 with overlapping binaries
        let keg2 = prefix.join("Cellar/pkg2/1.0.0");
        let bin2 = keg2.join("bin");
        fs::create_dir_all(&bin2).unwrap();
        fs::write(bin2.join("tool-a"), b"x").unwrap();
        fs::write(bin2.join("tool-b"), b"y").unwrap();

        let result = linker.check_conflicts(&keg2);
        assert!(result.is_err());
        if let Err(Error::LinkConflict { conflicts }) = result {
            assert_eq!(conflicts.len(), 2);
        }
    }

    #[test]
    fn link_keg_rejects_conflicts_without_creating_links() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let keg1 = setup_keg(&tmp, "alpha");
        linker.link_keg(&keg1).unwrap();

        // keg2 has a binary named "alpha" that conflicts
        let keg2 = prefix.join("cellar/beta/1.0.0");
        let bin2 = keg2.join("bin");
        fs::create_dir_all(&bin2).unwrap();
        fs::write(bin2.join("alpha"), b"other").unwrap();
        fs::write(bin2.join("beta-only"), b"unique").unwrap();

        assert!(linker.link_keg(&keg2).is_err());
        // The non-conflicting file should NOT have been linked (all-or-none)
        assert!(!prefix.join("bin/beta-only").exists());
        // The opt link should also not exist
        assert!(!prefix.join("opt/beta").exists());
    }

    #[test]
    fn symlink_to_directory_in_keg_expands_without_conflict() {
        // Reproduces the gnu-sed / gnu-tar / findutils conflict from issue #69:
        // https://github.com/zerobrewhq/zerobrew/issues/69
        // each keg has `share/gnubin/man -> ../gnuman` (symlink to directory).
        // The linker should expand these into individual file symlinks so that
        // man pages from different kegs coexist.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        // keg1: share/gnubin/man -> ../gnuman, with gnuman/man1/sed.1
        let keg1 = prefix.join("Cellar/gnu-sed/4.9");
        fs::create_dir_all(keg1.join("share/gnuman/man1")).unwrap();
        fs::write(keg1.join("share/gnuman/man1/sed.1"), b"sed man").unwrap();
        fs::create_dir_all(keg1.join("share/gnubin")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../gnuman", keg1.join("share/gnubin/man")).unwrap();

        // keg2: share/gnubin/man -> ../gnuman, with gnuman/man1/tar.1
        let keg2 = prefix.join("Cellar/gnu-tar/1.35");
        fs::create_dir_all(keg2.join("share/gnuman/man1")).unwrap();
        fs::write(keg2.join("share/gnuman/man1/tar.1"), b"tar man").unwrap();
        fs::create_dir_all(keg2.join("share/gnubin")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../gnuman", keg2.join("share/gnubin/man")).unwrap();

        // Both should link without conflicts
        linker.link_keg(&keg1).unwrap();
        linker.link_keg(&keg2).unwrap();

        // Both man pages should be accessible
        assert!(prefix.join("share/gnubin/man/man1/sed.1").exists());
        assert!(prefix.join("share/gnubin/man/man1/tar.1").exists());
        // gnuman dirs should also be expanded and merged
        assert!(prefix.join("share/gnuman/man1/sed.1").exists());
        assert!(prefix.join("share/gnuman/man1/tar.1").exists());
    }

    #[test]
    fn check_conflicts_passes_for_symlink_to_directory() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let keg1 = prefix.join("Cellar/pkg1/1.0.0");
        fs::create_dir_all(keg1.join("libexec/realdir")).unwrap();
        fs::write(keg1.join("libexec/realdir/file1"), b"a").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("realdir", keg1.join("libexec/alias")).unwrap();

        let keg2 = prefix.join("Cellar/pkg2/1.0.0");
        fs::create_dir_all(keg2.join("libexec/realdir")).unwrap();
        fs::write(keg2.join("libexec/realdir/file2"), b"b").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("realdir", keg2.join("libexec/alias")).unwrap();

        linker.link_keg(&keg1).unwrap();
        // Pre-flight check should pass since the files don't overlap
        assert!(linker.check_conflicts(&keg2).is_ok());
    }

    #[test]
    fn upgrade_relinks_same_formula_to_new_version() {
        // Regression test for #331 (https://github.com/zerobrewhq/zerobrew/issues/331):
        // installing a newer version of an already-linked formula reported the
        // old version's symlinks as conflicts "belonging to" the formula
        // itself, so the prefix kept pointing at the old keg forever.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let old_keg = prefix.join("cellar/gh/1.0.0");
        fs::create_dir_all(old_keg.join("bin")).unwrap();
        fs::create_dir_all(old_keg.join("share/man/man1")).unwrap();
        fs::write(old_keg.join("bin/gh"), b"old").unwrap();
        fs::write(old_keg.join("share/man/man1/gh.1"), b"old man").unwrap();
        linker.link_keg(&old_keg).unwrap();

        let new_keg = prefix.join("cellar/gh/2.0.0");
        fs::create_dir_all(new_keg.join("bin")).unwrap();
        fs::create_dir_all(new_keg.join("share/man/man1")).unwrap();
        fs::write(new_keg.join("bin/gh"), b"new").unwrap();
        fs::write(new_keg.join("share/man/man1/gh.1"), b"new man").unwrap();

        assert!(
            linker.check_conflicts(&new_keg).is_ok(),
            "another version of the same formula must not count as a conflict"
        );
        linker.link_keg(&new_keg).unwrap();

        for link in ["bin/gh", "share/man/man1/gh.1"] {
            let target = fs::read_link(prefix.join(link)).unwrap();
            let target = target.to_string_lossy();
            assert!(
                target.contains("2.0.0"),
                "{link} must point at 2.0.0, got {target}"
            );
        }
    }

    #[test]
    fn relinks_when_old_keg_directory_was_removed() {
        // #331 fallout: an upgrade that removed the old keg but died before
        // relinking leaves dangling same-formula symlinks; the next install
        // must replace them instead of conflicting.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let old_keg = setup_keg(&tmp, "foo");
        linker.link_keg(&old_keg).unwrap();
        fs::remove_dir_all(&old_keg).unwrap();
        assert!(prefix.join("bin/foo").is_symlink());

        let new_keg = prefix.join("cellar/foo/2.0.0");
        fs::create_dir_all(new_keg.join("bin")).unwrap();
        fs::write(new_keg.join("bin/foo"), b"new").unwrap();

        assert!(linker.check_conflicts(&new_keg).is_ok());
        linker.link_keg(&new_keg).unwrap();

        let target = fs::read_link(prefix.join("bin/foo")).unwrap();
        assert!(target.to_string_lossy().contains("2.0.0"));
        assert!(prefix.join("bin/foo").exists(), "link must not be dangling");
    }

    #[test]
    fn replaces_dangling_symlink_from_other_formula() {
        // Orphaned links whose keg no longer exists (#188 fallout) used to
        // block unrelated installs with phantom conflicts. A dead link
        // protects nothing and is safe to replace.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        std::os::unix::fs::symlink(
            prefix.join("cellar/ghost/1.0.0/bin/tool"),
            prefix.join("bin/tool"),
        )
        .unwrap();

        let keg = prefix.join("cellar/tool/1.0.0");
        fs::create_dir_all(keg.join("bin")).unwrap();
        fs::write(keg.join("bin/tool"), b"real").unwrap();

        assert!(linker.check_conflicts(&keg).is_ok());
        linker.link_keg(&keg).unwrap();

        let target = fs::read_link(prefix.join("bin/tool")).unwrap();
        assert!(target.to_string_lossy().contains("cellar/tool/1.0.0"));
    }

    #[test]
    fn live_symlink_from_other_formula_still_conflicts() {
        // Replacement is limited to same-formula and dead links; a live link
        // owned by a different formula must keep failing all-or-none.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let keg1 = setup_keg(&tmp, "alpha");
        linker.link_keg(&keg1).unwrap();

        let keg2 = prefix.join("cellar/beta/1.0.0");
        fs::create_dir_all(keg2.join("bin")).unwrap();
        fs::write(keg2.join("bin/alpha"), b"other").unwrap();

        let result = linker.check_conflicts(&keg2);
        assert!(result.is_err());
        if let Err(Error::LinkConflict { conflicts }) = result {
            assert_eq!(conflicts[0].owned_by.as_deref(), Some("alpha"));
        }
        assert!(linker.link_keg(&keg2).is_err());
        let target = fs::read_link(prefix.join("bin/alpha")).unwrap();
        assert!(target.to_string_lossy().contains("alpha/1.0.0"));
    }

    #[test]
    fn upgrade_expands_legacy_directory_symlink_owned_by_same_formula() {
        // Whole-directory symlinks left by older layouts must be expanded and
        // replaced when the owning formula is upgraded, not reported as a
        // conflict for every file inside.
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        let old_keg = prefix.join("cellar/foo/1.0.0");
        fs::create_dir_all(old_keg.join("share/doc/foo")).unwrap();
        fs::write(old_keg.join("share/doc/foo/README"), b"old").unwrap();
        fs::create_dir_all(prefix.join("share/doc")).unwrap();
        std::os::unix::fs::symlink(old_keg.join("share/doc/foo"), prefix.join("share/doc/foo"))
            .unwrap();

        let new_keg = prefix.join("cellar/foo/2.0.0");
        fs::create_dir_all(new_keg.join("share/doc/foo")).unwrap();
        fs::write(new_keg.join("share/doc/foo/README"), b"new").unwrap();

        assert!(linker.check_conflicts(&new_keg).is_ok());
        linker.link_keg(&new_keg).unwrap();

        let readme = prefix.join("share/doc/foo/README");
        let target = fs::read_link(&readme).unwrap();
        assert!(target.to_string_lossy().contains("2.0.0"));
    }

    #[test]
    fn dangling_directory_symlink_is_replaced() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path();
        let linker = Linker::new(prefix).unwrap();

        std::os::unix::fs::symlink(
            prefix.join("cellar/foo/0.9.0/share/foo"),
            prefix.join("share/foo"),
        )
        .unwrap();

        let keg = prefix.join("cellar/foo/1.0.0");
        fs::create_dir_all(keg.join("share/foo")).unwrap();
        fs::write(keg.join("share/foo/data.txt"), b"data").unwrap();

        assert!(linker.check_conflicts(&keg).is_ok());
        linker.link_keg(&keg).unwrap();

        assert!(prefix.join("share/foo/data.txt").exists());
    }

    #[test]
    fn keg_name_from_symlink_attributes_dangling_links() {
        let tmp = TempDir::new().unwrap();
        let link = tmp.path().join("gh");
        std::os::unix::fs::symlink(tmp.path().join("cellar/gh/1.0.0/bin/gh"), &link).unwrap();
        assert_eq!(keg_name_from_symlink(&link).as_deref(), Some("gh"));
    }
}
