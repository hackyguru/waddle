//! Cover art for a track: the picture embedded in a local file's tags, or an Audius
//! track's artwork URL. Looked up once per path and remembered for the session.

use lofty::picture::PictureType;
use lofty::prelude::*;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Embedded pictures bigger than this aren't worth shipping to the UI as a data URL.
const MAX_BYTES: usize = 4 * 1024 * 1024;

fn cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static C: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// A URL the webview can show (`data:` for embedded art, `https:` for Audius), if there is one.
pub fn get(path: &str) -> Option<String> {
    if let Some(v) = cache().lock().get(path) {
        return v.clone();
    }
    let v = if let Some(id) = path.strip_prefix("audius://") {
        match crate::audius::track(id) {
            Ok(t) => t.artwork,
            // offline or a hiccup: don't remember "no art", try again next time
            Err(_) => return None,
        }
    } else if let Some(id) = path.strip_prefix("yt://") {
        match id.split('/').next().filter(|s| !s.is_empty()) {
            Some(vid) => Some(format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg")),
            None => None,
        }
    } else {
        embedded(path)
    };
    cache().lock().insert(path.to_string(), v.clone());
    v
}

fn embedded(path: &str) -> Option<String> {
    let file = lofty::read_from_path(path).ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag())?;
    let pics = tag.pictures();
    let pic = pics.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pics.first())?;
    let data = pic.data();
    if data.is_empty() || data.len() > MAX_BYTES {
        return None;
    }
    let mime = match data {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => "image/jpeg",
    };
    Some(format!("data:{mime};base64,{}", base64(data)))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard_alphabet_and_padding() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
    }
}
