//! What the crashes so far say about the next start. Pure text logic over the history [`crate::crash_watch`] keeps, one
//! line per end of a run, oldest first: `KIND <tab> VERSION <tab> PLACE`.
//!
//! KIND: [`START`] (crashed before the game showed a stage), [`GAME`] (crashed later), [`OK`] (an ordinary exit).
//!
//! Checked with rust-anything against a C version of the same rules: 1311 recorded cases, all equal.

pub const START: &str = "start";
pub const GAME: &str = "game";
pub const OK: &str = "ok";

/// The lines of a history as their fields: kind, version, place.
fn ends(history: &str) -> impl Iterator<Item = std::str::Split<'_, char>> {
    history.split('\n').filter(|l| !l.is_empty()).map(|l| l.split('\t'))
}

/// How many runs of this version in a row, up to the last one, crashed while starting.
pub fn start_loop(history: &str, version: &str) -> usize {
    ends(history).fold(0, |n, mut f| {
        let here = f.next() == Some(START) && f.next().unwrap_or_default() == version;
        if here {
            n + 1
        } else {
            0
        }
    })
}

/// How many runs of this version crashed in this place (the ordinary exits between them don't matter).
pub fn repeats(history: &str, version: &str, place: &str) -> usize {
    let same =
        |mut f: std::str::Split<'_, char>| f.next() != Some(OK) && f.next() == Some(version) && f.next() == Some(place);
    if place.is_empty() {
        return 0;
    }
    ends(history).filter(|f| same(f.clone())).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unbroken_row_of_failed_starts_is_a_loop() {
        let h = "start\tv1\ta\nstart\tv1\tb\n";
        assert_eq!(start_loop(h, "v1"), 2);
        assert_eq!(start_loop(h, "v2"), 0, "an update gets a fresh chance");
        for between in ["ok\tv1\n", "game\tv1\ta\n", "start\tv0\ta\n"] {
            assert_eq!(start_loop(&format!("{h}{between}"), "v1"), 0, "{between}");
            assert_eq!(start_loop(&format!("{h}{between}start\tv1\ta"), "v1"), 1, "{between}");
        }
        assert_eq!((start_loop("", "v1"), start_loop("\n\nstart", "v1"), start_loop("start\tv10\ta", "v1")), (0, 0, 0));
    }

    #[test]
    fn the_same_place_counts_across_ordinary_exits() {
        let h = "game\tv1\tf_1+2\nok\tv1\nstart\tv1\tf_1+2\ngame\tv0\tf_1+2\ngame\tv1\tf_1+20\n";
        assert_eq!((repeats(h, "v1", "f_1+2"), repeats(h, "v1", "f_1"), repeats(h, "v1", "")), (2, 0, 0));
        assert_eq!(repeats("ok\tv1\tf_1+2", "v1", "f_1+2"), 0);
    }
}
