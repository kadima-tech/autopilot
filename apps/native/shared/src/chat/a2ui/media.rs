//! The documents `Video` and `AudioPlayer` play in: GPUI has no media
//! player, so the view hosts the system WebKit (`autopilot_ui::web_preview`)
//! on a page holding one `<video>` or `<audio>` element with the browser's
//! own controls. The page loads only the media and its poster: no script,
//! no other content.

use super::functions::is_web_url;

/// Whether `url` can play inline: an absolute `http(s)` URL or a `data:` URL.
/// A relative URL has no page to resolve against in a conversation.
pub fn playable(url: &str) -> bool {
    let url = url.trim();
    is_web_url(url) || url.starts_with("data:")
}

fn attribute(value: &str) -> String {
    value
        .trim()
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Where an `Image` comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    /// An absolute `http(s)` URL, fetched by the app's web client.
    Web(String),
    /// A base64 `data:image/…` URL, decoded: its media type and bytes.
    Inline { mime: String, bytes: Vec<u8> },
}

/// The picture behind an `Image` URL; `None` when it cannot be shown (a
/// relative URL, or a `data:` URL that is not a base64 image).
pub fn picture(url: &str) -> Option<Picture> {
    use base64::Engine as _;
    let url = url.trim();
    if is_web_url(url) {
        return Some(Picture::Web(url.to_owned()));
    }
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = head
        .strip_suffix(";base64")?
        .split(';')
        .next()?
        .to_ascii_lowercase();
    if !mime.starts_with("image/") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .ok()?;
    Some(Picture::Inline { mime, bytes })
}

/// What kind of player a document holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Player {
    Video,
    Audio,
}

/// The page for one player of `url` (and, for a video, its `poster`), on a
/// `background` colour (`0xRRGGBB`); `None` for a URL that cannot play.
pub fn document(
    player: Player,
    url: &str,
    poster: Option<&str>,
    background: u32,
) -> Option<String> {
    if !playable(url) {
        return None;
    }
    let poster = poster
        .filter(|poster| playable(poster))
        .map(|poster| format!(" poster=\"{}\"", attribute(poster)))
        .unwrap_or_default();
    let element = match player {
        Player::Video => format!(
            "<video controls playsinline preload=\"metadata\"{poster} src=\"{}\"></video>",
            attribute(url)
        ),
        Player::Audio => format!(
            "<audio controls preload=\"metadata\" src=\"{}\"></audio>",
            attribute(url)
        ),
    };
    Some(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; media-src http: https: data:; img-src http: https: data:; style-src 'unsafe-inline'\">\
         <style>html,body{{margin:0;height:100%;overflow:hidden;background:#{background:06x};color-scheme:dark}}\
         video,audio{{display:block;width:100%;height:100%;object-fit:contain;background:#{background:06x}}}</style>\
         </head><body>{element}</body></html>"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_load_only_their_media() {
        let page = document(
            Player::Video,
            "https://a.example/v.mp4",
            Some("https://a.example/p.jpg"),
            0x101010,
        )
        .unwrap();
        assert!(page.contains("<video controls"));
        assert!(page.contains("src=\"https://a.example/v.mp4\""));
        assert!(page.contains("poster=\"https://a.example/p.jpg\""));
        assert!(page.contains("default-src 'none'"));
        assert!(!page.contains("<script"));
        let audio = document(Player::Audio, "https://a.example/a.mp3", None, 0).unwrap();
        assert!(audio.contains("<audio controls") && !audio.contains("poster"));
    }

    #[test]
    fn a_url_cannot_leave_its_attribute() {
        let page = document(
            Player::Audio,
            "https://a.example/a.mp3\"><script>x</script>",
            None,
            0,
        )
        .unwrap();
        assert!(!page.contains("<script>"));
        assert!(page.contains("&quot;&gt;&lt;script&gt;"));
    }

    #[test]
    fn pictures_are_web_urls_or_inline_images() {
        assert_eq!(
            picture(" https://a.example/x.png "),
            Some(Picture::Web("https://a.example/x.png".into()))
        );
        assert_eq!(
            picture("data:image/png;base64,UE5H"),
            Some(Picture::Inline {
                mime: "image/png".into(),
                bytes: b"PNG".to_vec()
            })
        );
        assert_eq!(picture("data:text/html;base64,UE5H"), None);
        assert_eq!(picture("data:image/svg+xml,<svg/>"), None);
        assert_eq!(picture("/img/x.png"), None);
    }

    #[test]
    fn only_absolute_and_data_urls_play() {
        assert!(document(Player::Video, "/videos/v.mp4", None, 0).is_none());
        assert!(document(Player::Video, "javascript:alert(1)", None, 0).is_none());
        assert!(playable("data:audio/mp3;base64,AAAA"));
        let page = document(
            Player::Video,
            "https://a.example/v.mp4",
            Some("/poster.jpg"),
            0,
        )
        .unwrap();
        assert!(!page.contains("poster"));
    }
}
