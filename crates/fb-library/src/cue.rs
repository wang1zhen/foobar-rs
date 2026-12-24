//! CUE sheets: one audio file holding several tracks.

use std::{path::Path, time::Duration};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};

/// Sheets are tiny; anything larger is not one.
const MAX_SIZE: u64 = 1024 * 1024;
/// `INDEX` times count CD frames.
const FRAMES_PER_SECOND: u64 = 75;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct CueSheet {
    pub(crate) title: Option<String>,
    pub(crate) performer: Option<String>,
    pub(crate) year: Option<u32>,
    pub(crate) disc_no: Option<u32>,
    pub(crate) album_gain: Option<f32>,
    pub(crate) album_peak: Option<f32>,
    pub(crate) files: Vec<CueFile>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct CueFile {
    pub(crate) name: String,
    pub(crate) tracks: Vec<CueTrack>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct CueTrack {
    pub(crate) number: u32,
    pub(crate) title: Option<String>,
    pub(crate) performer: Option<String>,
    pub(crate) start: Duration,
    pub(crate) gain: Option<f32>,
    pub(crate) peak: Option<f32>,
}

pub(crate) fn read(path: &Path) -> std::io::Result<CueSheet> {
    if std::fs::metadata(path)?.len() > MAX_SIZE {
        return Err(std::io::Error::other("the CUE sheet is too large"));
    }
    Ok(parse(&decode(&std::fs::read(path)?)))
}

/// Sheets carry no encoding: UTF-8 (or a BOM) first, then a guess, which covers
/// the usual Shift-JIS, GBK and Big5 rips.
pub(crate) fn decode(bytes: &[u8]) -> String {
    if encoding_rs::Encoding::for_bom(bytes).is_none()
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return text.to_owned();
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    // `decode` honours a BOM over the given encoding.
    let encoding = detector.guess(None, Utf8Detection::Deny);
    encoding.decode(bytes).0.into_owned()
}

fn parse(text: &str) -> CueSheet {
    let mut sheet = CueSheet::default();
    let mut index_seen = None;
    for line in text.lines() {
        let line = line.trim();
        let (command, rest) = split_word(line);
        let track = sheet
            .files
            .last_mut()
            .and_then(|file| file.tracks.last_mut());
        match command.to_ascii_uppercase().as_str() {
            "FILE" => sheet.files.push(CueFile {
                name: value(rest),
                tracks: Vec::new(),
            }),
            "TRACK" => {
                let (number, kind) = split_word(rest);
                index_seen = None;
                if kind.eq_ignore_ascii_case("AUDIO")
                    && let (Ok(number), Some(file)) = (number.parse(), sheet.files.last_mut())
                {
                    file.tracks.push(CueTrack {
                        number,
                        ..CueTrack::default()
                    });
                }
            }
            "TITLE" => match track {
                Some(track) => track.title = text_value(rest),
                None => sheet.title = text_value(rest),
            },
            "PERFORMER" => match track {
                Some(track) => track.performer = text_value(rest),
                None => sheet.performer = text_value(rest),
            },
            "INDEX" => {
                let (number, time) = split_word(rest);
                // INDEX 01 is where the track starts; INDEX 00 is its pre-gap.
                if let (Some(track), Ok(number @ 0..=1), Some(time)) =
                    (track, number.parse::<u32>(), parse_time(time))
                    && index_seen.is_none_or(|seen| seen < number)
                {
                    track.start = time;
                    index_seen = Some(number);
                }
            }
            "REM" => {
                let (key, rest) = split_word(rest);
                let gain = || crate::scan::parse_replay_gain(&value(rest));
                match (key.to_ascii_uppercase().as_str(), track) {
                    ("DATE", None) => sheet.year = crate::scan::parse_year(&value(rest)),
                    ("DISCNUMBER", None) => sheet.disc_no = value(rest).parse().ok(),
                    ("REPLAYGAIN_ALBUM_GAIN", _) => sheet.album_gain = gain(),
                    ("REPLAYGAIN_ALBUM_PEAK", _) => sheet.album_peak = gain(),
                    ("REPLAYGAIN_TRACK_GAIN", Some(track)) => track.gain = gain(),
                    ("REPLAYGAIN_TRACK_PEAK", Some(track)) => track.peak = gain(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    sheet
}

fn split_word(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    line.split_once(char::is_whitespace)
        .map_or((line, ""), |(word, rest)| (word, rest.trim()))
}

/// First quoted string, or the first word.
fn value(rest: &str) -> String {
    match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default().to_owned(),
        None => split_word(rest).0.to_owned(),
    }
}

/// Like [`value`], but unquoted text extends to the end of the line.
fn text_value(rest: &str) -> Option<String> {
    let text = if rest.starts_with('"') {
        value(rest)
    } else {
        rest.to_owned()
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `mm:ss:ff`
fn parse_time(time: &str) -> Option<Duration> {
    let mut parts = time.trim().split(':').map(str::parse::<u64>);
    let (minutes, seconds, frames) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    if parts.next().is_some() || minutes > 100_000 || seconds > 59 || frames >= FRAMES_PER_SECOND {
        return None;
    }
    Some(
        Duration::from_secs(minutes * 60 + seconds)
            // Rounded up, so that converting back to samples cannot land on
            // the last sample before the boundary.
            + Duration::from_nanos((frames * 1_000_000_000).div_ceil(FRAMES_PER_SECOND)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = r#"REM DATE 2004
REM REPLAYGAIN_ALBUM_GAIN -7.10 dB
PERFORMER "The Band"
TITLE "An Album"
FILE "An Album.flac" WAVE
  TRACK 01 AUDIO
    TITLE "First"
    REM REPLAYGAIN_TRACK_GAIN -6.00 dB
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE Second one
    PERFORMER "Guest"
    INDEX 00 03:58:10
    INDEX 01 04:00:37
"#;

    #[test]
    fn parses_tracks_and_album_fields() {
        let sheet = parse(SHEET);
        assert_eq!(sheet.title.as_deref(), Some("An Album"));
        assert_eq!(sheet.performer.as_deref(), Some("The Band"));
        assert_eq!((sheet.year, sheet.album_gain), (Some(2004), Some(-7.1)));
        assert_eq!(sheet.files.len(), 1);
        assert_eq!(sheet.files[0].name, "An Album.flac");
        let tracks = &sheet.files[0].tracks;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].gain, Some(-6.0));
        assert_eq!(tracks[1].title.as_deref(), Some("Second one"));
        assert_eq!(tracks[1].performer.as_deref(), Some("Guest"));
        // 37/75 s is sample 21756 at 44.1 kHz.
        let samples = tracks[1].start.as_nanos() * 44_100 / 1_000_000_000;
        assert_eq!(samples, 240 * 44_100 + 21_756);
    }

    #[test]
    fn malformed_lines_are_ignored() {
        let sheet = parse("TRACK 01 AUDIO\nINDEX 01 xx\nFILE\nTRACK 99999999999 AUDIO\nTITLE\n");
        assert_eq!(sheet.files.len(), 1);
        assert!(sheet.files[0].tracks.is_empty());
        assert_eq!(parse_time("00:60:00"), None);
        assert_eq!(parse_time("99999999999999:00:00"), None);
    }

    #[test]
    fn decodes_legacy_asian_encodings_and_boms() {
        let japanese = "PERFORMER \"宇多田ヒカル\"\nTITLE \"初恋のうたをきかせて\"\n";
        let (bytes, ..) = encoding_rs::SHIFT_JIS.encode(japanese);
        assert_eq!(decode(&bytes), japanese);
        let chinese = "PERFORMER \"周杰伦\"\nTITLE \"七里香与晴天的故事\"\n";
        let (bytes, ..) = encoding_rs::GBK.encode(chinese);
        assert_eq!(decode(&bytes), chinese);
        assert_eq!(decode(b"\xef\xbb\xbfTITLE \"x\""), "TITLE \"x\"");
    }
}
