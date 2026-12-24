//! Lyrics stored next to or inside an audio file.

use std::fs;
use std::io::Read;
use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;

use crate::cue::decode;

/// Larger `.lrc` files are not lyrics.
const MAX_BYTES: u64 = 1024 * 1024;

/// Text of `<name>.lrc` in the same folder, or else of the embedded lyrics tag.
///
/// The text may be LRC or plain; unreadable files count as having no lyrics.
pub fn read_lyrics(audio: &Path) -> Option<String> {
    ["lrc", "LRC"]
        .into_iter()
        .find_map(|extension| read_file(&audio.with_extension(extension)))
        .or_else(|| embedded(audio))
        .filter(|text| !text.trim().is_empty())
}

fn read_file(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then(|| decode(&bytes))
}

fn embedded(audio: &Path) -> Option<String> {
    let tagged = lofty::read_from_path(audio).ok()?;
    tagged.tags().iter().find_map(|tag| {
        [ItemKey::Lyrics, ItemKey::UnsyncLyrics]
            .into_iter()
            .find_map(|key| tag.get_string(key))
            .map(str::to_owned)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_neighbouring_lrc_file_is_found_and_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("歌.flac");
        fs::write(&audio, b"not audio").unwrap();
        assert_eq!(read_lyrics(&audio), None);
        let text = "[00:01.00]我们的歌词，用旧的编码保存\n[00:02.00]第二行也是中文\n";
        let (bytes, _, _) = encoding_rs::GBK.encode(text);
        fs::write(dir.path().join("歌.lrc"), &bytes).unwrap();
        assert_eq!(read_lyrics(&audio).as_deref(), Some(text));
        fs::write(dir.path().join("歌.lrc"), " \n").unwrap();
        assert_eq!(read_lyrics(&audio), None);
    }
}
