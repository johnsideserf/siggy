//! Test-only helpers shared by the unit-test modules.

use std::cell::RefCell;
use std::path::PathBuf;

use tempfile::TempDir;

thread_local! {
    static TEMP_DIRS: RefCell<Vec<TempDir>> = const { RefCell::new(Vec::new()) };
}

/// Create a temporary directory that is removed when the current thread exits.
///
/// The test harness runs each test on its own thread, so the directory lives
/// as long as the test and is deleted right after it, instead of piling up in
/// `$TMPDIR` the way a leaked `TempDir` does.
pub(crate) fn test_tempdir() -> PathBuf {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().to_path_buf();
    TEMP_DIRS.with(|dirs| dirs.borrow_mut().push(dir));
    path
}

/// A text that, behind an indent of two, puts its last characters past a row
/// of `width` columns (4 or more) if its wide characters are miscounted:
/// letters that nearly fill a row, a zero-width space, then emoji, the last
/// of them with a mark that takes a column of its own.
pub(crate) fn wide_text_for(width: u16) -> String {
    let width = usize::from(width);
    let letters = "a".repeat(width - 1);
    let emoji = "👍".repeat((width - 2) / 2) + &"a".repeat(width % 2);
    format!("{letters}\u{200b}{emoji}👍\u{ff9e}a")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempdir_exists_while_the_thread_runs_and_is_removed_after() {
        let path = std::thread::spawn(|| {
            let path = test_tempdir();
            std::fs::write(path.join("file.txt"), "x").unwrap();
            assert!(path.join("file.txt").exists());
            path
        })
        .join()
        .unwrap();

        assert!(!path.exists());
    }

    #[test]
    fn each_call_returns_its_own_directory() {
        let (a, b) = (test_tempdir(), test_tempdir());

        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
    }

    /// `scripts/check-test-tmpdir.sh` sets `SIGGY_TEST_EXPECT_TMPDIR` to the
    /// fresh dir it hands the run. Fail if the tests don't actually use it
    /// (e.g. Windows ignoring the TMP/TEMP override), because then the leak
    /// guard would pass without checking anything. No-op when unset.
    #[test]
    fn test_tempdirs_land_in_the_dir_the_leak_guard_watches() {
        let Some(expected) = std::env::var_os("SIGGY_TEST_EXPECT_TMPDIR") else {
            return;
        };
        let expected = std::fs::canonicalize(&expected).expect("guard dir exists");
        let actual = std::fs::canonicalize(std::env::temp_dir()).expect("temp_dir exists");
        assert_eq!(
            actual, expected,
            "std::env::temp_dir() ignores the guard's temp dir"
        );

        let dir = std::fs::canonicalize(test_tempdir()).unwrap();
        assert!(
            dir.starts_with(&expected),
            "{} is outside {}",
            dir.display(),
            expected.display()
        );
    }
}
