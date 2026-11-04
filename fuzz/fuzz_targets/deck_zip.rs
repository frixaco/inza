//! Deck packages as ZIP archives (DECK_DESIGN §1, §11) from arbitrary
//! bytes: `files_from_zip`, then `read_package` and `check_package`.
//! Checks:
//!
//! - no panic, no timeout, memory bounded: an archive never unpacks past
//!   `MAX_FILE_BYTES` per file or `MAX_PACKAGE_BYTES` in total, whatever
//!   sizes it declares;
//! - unpacked paths are safe: relative, `/`-separated, no `..`;
//! - every problem names a file path (a broken archive names none: it is
//!   the input itself);
//! - the verdict and the problems are deterministic, and `read_package`
//!   and `check_package` agree;
//! - a package that reads OK survives `write_zip` → `files_from_zip` →
//!   `read_package` unchanged.
#![no_main]

use inza_deck::{
    ErrorCode, MAX_FILE_BYTES, MAX_PACKAGE_BYTES, WriteOptions, check_package, files_from_zip,
    read_package, write_zip,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let unpacked = files_from_zip(data);
    assert_eq!(
        unpacked,
        files_from_zip(data),
        "unpacking is not deterministic"
    );
    let files = match unpacked {
        Ok(files) => files,
        Err(r) => {
            assert!(!r.problems.is_empty(), "a rejected ZIP lists its problems");
            for p in &r.problems {
                assert!(
                    matches!(
                        p.code,
                        ErrorCode::PackageZipInvalid
                            | ErrorCode::PackageZipLayout
                            | ErrorCode::PackageUnreadable
                            | ErrorCode::PackageTooLarge
                    ),
                    "unexpected ZIP problem: {p:?}"
                );
                if p.code != ErrorCode::PackageZipInvalid {
                    assert!(
                        p.file.as_deref().is_some_and(|f| !f.is_empty()),
                        "problem without its entry: {p:?}"
                    );
                }
            }
            return;
        }
    };
    let mut total = 0u64;
    for (path, bytes) in &files {
        assert!(
            !path.starts_with('/') && !path.contains('\\') && !path.split('/').any(|s| s == ".."),
            "unsafe path unpacked: {path:?}"
        );
        assert!(bytes.len() as u64 <= MAX_FILE_BYTES, "{path} is too large");
        total += bytes.len() as u64;
    }
    assert!(total <= MAX_PACKAGE_BYTES, "package is too large");

    let report = check_package(&files);
    assert_eq!(
        report,
        check_package(&files),
        "verdict is not deterministic"
    );
    for p in &report.problems {
        assert!(
            p.file.as_deref().is_some_and(|f| !f.is_empty()),
            "problem without a file: {p:?}"
        );
    }
    match read_package(&files) {
        Err(r) => assert_eq!(r, report, "read_package and check_package disagree"),
        Ok(package) => {
            assert!(report.is_ok(), "read_package and check_package disagree");
            let opts = WriteOptions {
                include_personal: true,
            };
            let zip = write_zip(&package, &opts);
            let again = read_package(&files_from_zip(&zip).expect("written ZIP reads back"))
                .unwrap_or_else(|r| panic!("written package must read back:\n{r}"));
            assert_eq!(again, package, "ZIP round trip changed the package");
        }
    }
});
