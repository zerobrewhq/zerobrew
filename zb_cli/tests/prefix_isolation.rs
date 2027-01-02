use std::fs;
use std::process::Command;

use zb_io::storage::Database;

#[test]
fn cli_prefix_without_root_uses_self_contained_database() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let real_root = tmp.path().join("real-root");
    let scratch_prefix = tmp.path().join("scratch-prefix");

    fs::create_dir_all(real_root.join("db")).expect("create real db dir");
    let mut db = Database::open(&real_root.join("db").join("zb.sqlite3")).expect("open real db");
    let tx = db.transaction().expect("begin tx");
    tx.record_install("micro", "2.0.15", "deadbeef")
        .expect("record install");
    tx.commit().expect("commit tx");
    drop(db);

    let zb = env!("CARGO_BIN_EXE_zb");

    // Passing --prefix without --root must isolate db/store/cache under the
    // scratch prefix even when ZEROBREW_ROOT points to the real installation.
    let isolated = Command::new(zb)
        .env("HOME", tmp.path())
        .env("SHELL", "/bin/sh")
        .env("ZEROBREW_ROOT", &real_root)
        .env("ZEROBREW_AUTO_INIT", "true")
        .args(["--prefix"])
        .arg(&scratch_prefix)
        .arg("list")
        .output()
        .expect("run isolated zb list");
    assert!(isolated.status.success(), "{isolated:?}");
    let isolated_stdout = String::from_utf8_lossy(&isolated.stdout);
    assert!(
        !isolated_stdout.contains("micro"),
        "scratch prefix leaked real root package list: {isolated_stdout}"
    );
    assert!(
        scratch_prefix.join("db").join("zb.sqlite3").is_file(),
        "expected scratch database to be created under --prefix"
    );

    // Passing both --root and --prefix explicitly preserves the split layout.
    let explicit = Command::new(zb)
        .env("HOME", tmp.path())
        .env("SHELL", "/bin/sh")
        .env("ZEROBREW_AUTO_INIT", "true")
        .arg("--root")
        .arg(&real_root)
        .arg("--prefix")
        .arg(&scratch_prefix)
        .arg("list")
        .output()
        .expect("run explicit root+prefix zb list");
    assert!(explicit.status.success(), "{explicit:?}");
    let explicit_stdout = String::from_utf8_lossy(&explicit.stdout);
    assert!(
        explicit_stdout.contains("micro"),
        "explicit --root + --prefix should read real root db: {explicit_stdout}"
    );
}
