//! Lyrics as plain text or in the LRC format (`[mm:ss.xx]line`).

use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LyricLine {
    /// When the line is sung; `None` in lyrics without timestamps.
    pub time: Option<Duration>,
    pub text: String,
}

/// Parses LRC or plain text.
///
/// With at least one timestamp the result is sorted by time, a line with
/// several timestamps is repeated, `[offset:ms]` is applied and lines without
/// a timestamp are dropped. Otherwise every line is returned as it is.
pub fn parse_lyrics(text: &str) -> Vec<LyricLine> {
    let text = text.trim_start_matches('\u{feff}');
    let mut timed = Vec::new();
    let mut offset = 0i64;
    for line in text.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            if let Some(time) = timestamp(tag) {
                times.push(time);
            } else if let Some(value) = tag.strip_prefix("offset:") {
                offset = value.trim().parse().unwrap_or(0);
            } else {
                break;
            }
            rest = after.trim_start();
        }
        let words = strip_word_times(rest);
        timed.extend(times.into_iter().map(|time| (time, words.clone())));
    }
    if timed.is_empty() {
        let mut lines: Vec<LyricLine> = text
            .trim()
            .lines()
            .filter(|line| !is_metadata(line.trim()))
            .map(|line| LyricLine {
                time: None,
                text: line.trim().to_owned(),
            })
            .collect();
        lines.dedup_by(|a, b| a.text.is_empty() && b.text.is_empty());
        return lines;
    }
    timed.sort_by_key(|(time, _)| *time);
    timed
        .into_iter()
        .map(|(time, text)| LyricLine {
            // A positive offset shows lyrics earlier.
            time: Some(Duration::from_millis(
                time.saturating_add_signed(offset.saturating_neg()),
            )),
            text,
        })
        .collect()
}

/// The line being sung at `position`: the last one that has started.
pub fn current_line(lines: &[LyricLine], position: Duration) -> Option<usize> {
    lines
        .partition_point(|line| line.time.is_some_and(|time| time <= position))
        .checked_sub(1)
}

/// Milliseconds from `mm:ss`, `mm:ss.xx` or `mm:ss:xx`.
fn timestamp(tag: &str) -> Option<u64> {
    let (minutes, rest) = tag.split_once(':')?;
    let minutes: u64 = minutes.trim().parse().ok()?;
    let (seconds, fraction) = rest.split_once(['.', ':']).unwrap_or((rest, ""));
    let seconds: u64 = seconds.trim().parse().ok()?;
    if !fraction.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let digits: String = fraction.chars().chain("000".chars()).take(3).collect();
    let millis: u64 = digits.parse().ok()?;
    minutes
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)
}

/// Removes the per-word `<mm:ss.xx>` marks of enhanced LRC.
fn strip_word_times(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('<') {
        out.push_str(before);
        match after.split_once('>') {
            Some((tag, after)) if timestamp(tag).is_some() => rest = after,
            _ => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// `[ar:Artist]` and similar header lines.
fn is_metadata(line: &str) -> bool {
    line.strip_prefix('[')
        .and_then(|line| line.strip_suffix(']'))
        .and_then(|line| line.split_once(':'))
        .is_some_and(|(key, _)| {
            matches!(
                key,
                "ar" | "al" | "ti" | "au" | "by" | "re" | "ve" | "length" | "offset"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(millis: u64, text: &str) -> LyricLine {
        LyricLine {
            time: Some(Duration::from_millis(millis)),
            text: text.to_owned(),
        }
    }

    #[test]
    fn lrc_is_sorted_repeated_and_shifted() {
        let text = "\u{feff}[ti:Song]\n[offset:500]\n[00:10.5][01:02.345]副歌\n[00:01]  one \n\n[00:20:25]<00:20.25>a <00:21.00>b <3";
        assert_eq!(
            parse_lyrics(text),
            [
                at(500, "one"),
                at(10_000, "副歌"),
                at(19_750, "a b <3"),
                at(61_845, "副歌"),
            ]
        );
        assert_eq!(parse_lyrics("[offset:9000]\n[00:01]x"), [at(0, "x")]);
    }

    #[test]
    fn plain_text_keeps_its_lines() {
        let lines = parse_lyrics("[ar:Someone]\nfirst\n\n\n[Chorus]\nlast\n");
        let texts: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["first", "", "[Chorus]", "last"]);
        assert!(lines.iter().all(|line| line.time.is_none()));
        assert!(parse_lyrics("  \n").is_empty());
    }

    #[test]
    fn current_line_is_the_last_started_one() {
        let lines = parse_lyrics("[00:01]a\n[00:02]b");
        let line = |millis| current_line(&lines, Duration::from_millis(millis));
        assert_eq!(line(999), None);
        assert_eq!(line(1_000), Some(0));
        assert_eq!(line(90_000), Some(1));
        let plain = parse_lyrics("a\nb");
        assert_eq!(current_line(&plain, Duration::from_secs(5)), None);
    }
}
