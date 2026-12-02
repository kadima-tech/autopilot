//! A small RFB (VNC) client for the virtual machine's own VNC server.
//!
//! Virtualization.framework serves a guest's screen over VNC on the host's
//! loopback (`tart run --vnc-experimental`). Reading the framebuffer there
//! needs no permission inside the guest (an in-guest `screencapture` without
//! Screen Recording shows only the wallpaper) and never touches the user's
//! own screen. Pointer and key events go the same way.
//!
//! The server stops the whole virtual machine when a client does not accept
//! the desktop-size pseudo-encodings, so they are always advertised.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use des::cipher::{BlockEncrypt, KeyInit};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Where a guest's VNC server listens, as `tart run` prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub password: String,
}

/// The endpoint in a `vnc://:password@host:port` line, wherever it appears.
pub fn parse_endpoint(text: &str) -> Option<Endpoint> {
    let start = text.find("vnc://")? + "vnc://".len();
    let rest: String = text[start..].chars().take_while(|c| !c.is_whitespace()).collect();
    let rest = rest.trim_end_matches(['.', '/']);
    let (userinfo, hostport) = rest.rsplit_once('@').unwrap_or(("", rest));
    let password = userinfo.split_once(':').map(|(_, password)| password).unwrap_or(userinfo).to_owned();
    let (host, port) = hostport.rsplit_once(':')?;
    Some(Endpoint { host: host.to_owned(), port: port.parse().ok()?, password })
}

const ENCODING_RAW: i32 = 0;
const ENCODING_DESKTOP_SIZE: i32 = -223;
const ENCODING_LAST_RECT: i32 = -224;
const ENCODING_EXTENDED_DESKTOP_SIZE: i32 = -308;

/// How long one exchange with the server may take.
const IO_TIMEOUT: Duration = Duration::from_secs(20);

/// The server's pixel layout; only 32-bit true colour is read.
#[derive(Debug, Clone, Copy)]
struct PixelFormat {
    big_endian: bool,
    red_shift: u8,
    green_shift: u8,
    blue_shift: u8,
}

pub struct Vnc {
    stream: TcpStream,
    pub width: u16,
    pub height: u16,
    format: PixelFormat,
}

/// A captured screen: RGB, three bytes a pixel, row by row.
pub struct Frame {
    pub width: u16,
    pub height: u16,
    pub rgb: Vec<u8>,
}

impl Vnc {
    pub async fn connect(endpoint: &Endpoint) -> Result<Self> {
        let stream = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect((endpoint.host.as_str(), endpoint.port)))
            .await
            .map_err(|_| anyhow!("the desktop's screen did not answer"))?
            .with_context(|| format!("could not reach the desktop's screen at {}:{}", endpoint.host, endpoint.port))?;
        stream.set_nodelay(true).ok();
        let mut vnc = Vnc { stream, width: 0, height: 0, format: PixelFormat { big_endian: false, red_shift: 16, green_shift: 8, blue_shift: 0 } };
        tokio::time::timeout(IO_TIMEOUT, vnc.handshake(&endpoint.password)).await.map_err(|_| anyhow!("the desktop's screen did not finish connecting"))??;
        Ok(vnc)
    }

    async fn handshake(&mut self, password: &str) -> Result<()> {
        let mut version = [0u8; 12];
        self.stream.read_exact(&mut version).await?;
        if !version.starts_with(b"RFB ") {
            bail!("the desktop's screen is not a VNC server");
        }
        self.stream.write_all(b"RFB 003.008\n").await?;
        let count = self.stream.read_u8().await? as usize;
        if count == 0 {
            bail!("the desktop's screen refused the connection: {}", self.read_reason().await?);
        }
        let mut types = vec![0u8; count];
        self.stream.read_exact(&mut types).await?;
        if types.contains(&2) {
            self.stream.write_u8(2).await?;
            let mut challenge = [0u8; 16];
            self.stream.read_exact(&mut challenge).await?;
            self.stream.write_all(&vnc_auth_response(password, challenge)).await?;
        } else if types.contains(&1) {
            self.stream.write_u8(1).await?;
        } else {
            bail!("the desktop's screen offers no supported sign-in ({types:?})");
        }
        if self.stream.read_u32().await? != 0 {
            bail!("the desktop's screen refused the password: {}", self.read_reason().await.unwrap_or_default());
        }
        // ClientInit: share the screen with any other viewer.
        self.stream.write_u8(1).await?;
        self.width = self.stream.read_u16().await?;
        self.height = self.stream.read_u16().await?;
        let mut format = [0u8; 16];
        self.stream.read_exact(&mut format).await?;
        let (bits, true_colour) = (format[0], format[3]);
        if bits != 32 || true_colour == 0 {
            bail!("the desktop's screen uses an unsupported pixel format ({bits} bits)");
        }
        self.format = PixelFormat { big_endian: format[2] != 0, red_shift: format[10], green_shift: format[11], blue_shift: format[12] };
        let name_len = self.stream.read_u32().await? as usize;
        let mut name = vec![0u8; name_len.min(4096)];
        self.stream.read_exact(&mut name).await?;
        let encodings = [ENCODING_RAW, ENCODING_DESKTOP_SIZE, ENCODING_EXTENDED_DESKTOP_SIZE, ENCODING_LAST_RECT];
        let mut message = vec![2u8, 0];
        message.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
        for encoding in encodings {
            message.extend_from_slice(&encoding.to_be_bytes());
        }
        self.stream.write_all(&message).await?;
        Ok(())
    }

    async fn read_reason(&mut self) -> Result<String> {
        let len = self.stream.read_u32().await? as usize;
        let mut reason = vec![0u8; len.min(4096)];
        self.stream.read_exact(&mut reason).await?;
        Ok(String::from_utf8_lossy(&reason).into_owned())
    }

    /// The whole screen as it is now.
    pub async fn frame(&mut self) -> Result<Frame> {
        tokio::time::timeout(Duration::from_secs(60), self.read_frame()).await.map_err(|_| anyhow!("the desktop's screen did not send a picture"))?
    }

    async fn read_frame(&mut self) -> Result<Frame> {
        let mut rgb = vec![0u8; self.width as usize * self.height as usize * 3];
        // A resize arrives as its own update; ask again until pixels come.
        // x11vnc (the Linux desktops) answers every full request with only
        // the screen's size, so after two of those ask for what changed,
        // which it answers with the whole screen.
        for attempt in 0..4 {
            self.request_update(attempt >= 2).await?;
            let mut painted = false;
            loop {
                match self.stream.read_u8().await? {
                    0 => {
                        self.stream.read_u8().await?;
                        let rects = self.stream.read_u16().await?;
                        for _ in 0..rects {
                            let (x, y, w, h) = (self.stream.read_u16().await?, self.stream.read_u16().await?, self.stream.read_u16().await?, self.stream.read_u16().await?);
                            match self.stream.read_i32().await? {
                                ENCODING_RAW => {
                                    let mut data = vec![0u8; w as usize * h as usize * 4];
                                    self.stream.read_exact(&mut data).await?;
                                    self.paint(&mut rgb, x, y, w, h, &data);
                                    painted = true;
                                }
                                ENCODING_DESKTOP_SIZE => self.resize(&mut rgb, w, h),
                                ENCODING_EXTENDED_DESKTOP_SIZE => {
                                    let screens = self.stream.read_u8().await? as usize;
                                    let mut rest = vec![0u8; 3 + 16 * screens];
                                    self.stream.read_exact(&mut rest).await?;
                                    self.resize(&mut rgb, w, h);
                                }
                                ENCODING_LAST_RECT => break,
                                other => bail!("the desktop's screen sent an unsupported encoding ({other})"),
                            }
                        }
                        break;
                    }
                    1 => {
                        let mut header = [0u8; 5];
                        self.stream.read_exact(&mut header).await?;
                        let colours = u16::from_be_bytes([header[3], header[4]]) as usize;
                        let mut skip = vec![0u8; colours * 6];
                        self.stream.read_exact(&mut skip).await?;
                    }
                    2 => {}
                    3 => {
                        let mut pad = [0u8; 3];
                        self.stream.read_exact(&mut pad).await?;
                        let len = self.stream.read_u32().await? as usize;
                        let mut text = vec![0u8; len];
                        self.stream.read_exact(&mut text).await?;
                    }
                    other => bail!("the desktop's screen sent an unknown message ({other})"),
                }
            }
            if painted {
                return Ok(Frame { width: self.width, height: self.height, rgb });
            }
        }
        bail!("the desktop's screen sent no picture")
    }

    async fn request_update(&mut self, incremental: bool) -> Result<()> {
        let mut message = vec![3u8, incremental as u8, 0, 0, 0, 0];
        message.extend_from_slice(&self.width.to_be_bytes());
        message.extend_from_slice(&self.height.to_be_bytes());
        self.stream.write_all(&message).await?;
        Ok(())
    }

    fn resize(&mut self, rgb: &mut Vec<u8>, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        *rgb = vec![0u8; width as usize * height as usize * 3];
    }

    fn paint(&self, rgb: &mut [u8], x: u16, y: u16, w: u16, h: u16, data: &[u8]) {
        let format = self.format;
        for row in 0..h as usize {
            let target_y = y as usize + row;
            if target_y >= self.height as usize {
                break;
            }
            for col in 0..w as usize {
                let target_x = x as usize + col;
                if target_x >= self.width as usize {
                    break;
                }
                let at = (row * w as usize + col) * 4;
                let bytes = [data[at], data[at + 1], data[at + 2], data[at + 3]];
                let pixel = if format.big_endian { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) };
                let out = (target_y * self.width as usize + target_x) * 3;
                rgb[out] = (pixel >> format.red_shift) as u8;
                rgb[out + 1] = (pixel >> format.green_shift) as u8;
                rgb[out + 2] = (pixel >> format.blue_shift) as u8;
            }
        }
    }

    /// The pointer at (x, y) in screen pixels with the buttons in `mask` held (1 left, 2 middle, 4 right, 8 and 16 the wheel).
    pub async fn pointer(&mut self, mask: u8, x: u16, y: u16) -> Result<()> {
        let mut message = vec![5u8, mask];
        message.extend_from_slice(&x.to_be_bytes());
        message.extend_from_slice(&y.to_be_bytes());
        self.stream.write_all(&message).await?;
        Ok(())
    }

    /// Move to (x, y) in screen pixels and click; `button` 1 left, 2 middle, 3 right.
    pub async fn click(&mut self, x: u16, y: u16, button: u8, double: bool) -> Result<()> {
        if x >= self.width || y >= self.height {
            bail!("({x}, {y}) is outside the desktop's {}×{} screen", self.width, self.height);
        }
        let mask = 1u8 << (button.clamp(1, 3) - 1);
        self.pointer(0, x, y).await?;
        pause(60).await;
        for _ in 0..if double { 2 } else { 1 } {
            self.pointer(mask, x, y).await?;
            pause(50).await;
            self.pointer(0, x, y).await?;
            pause(80).await;
        }
        Ok(())
    }

    async fn key(&mut self, keysym: u32, down: bool) -> Result<()> {
        let mut message = vec![4u8, u8::from(down), 0, 0];
        message.extend_from_slice(&keysym.to_be_bytes());
        self.stream.write_all(&message).await?;
        Ok(())
    }

    /// Press a key with modifiers held, then release them in reverse.
    pub async fn chord(&mut self, chord: &Chord) -> Result<()> {
        for modifier in &chord.modifiers {
            self.key(*modifier, true).await?;
            pause(20).await;
        }
        self.key(chord.key, true).await?;
        pause(40).await;
        self.key(chord.key, false).await?;
        for modifier in chord.modifiers.iter().rev() {
            pause(20).await;
            self.key(*modifier, false).await?;
        }
        pause(40).await;
        Ok(())
    }

    /// Type text one character at a time, as [`char_chord`] presses each.
    pub async fn text(&mut self, text: &str, keymap: Keymap) -> Result<()> {
        for ch in text.chars() {
            self.chord(&char_chord(ch, keymap)).await?;
        }
        Ok(())
    }

    /// Wait for the server to apply what was sent before the connection closes.
    pub async fn settle(&mut self) {
        let _ = self.stream.flush().await;
        pause(150).await;
    }
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// VNC authentication: the challenge DES-encrypted with the password, each key byte bit-reversed.
fn vnc_auth_response(password: &str, challenge: [u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (slot, byte) in key.iter_mut().zip(password.bytes()) {
        *slot = byte.reverse_bits();
    }
    let cipher = des::Des::new_from_slice(&key).expect("an 8-byte DES key");
    let mut response = challenge;
    for block in response.chunks_mut(8) {
        cipher.encrypt_block(block.into());
    }
    response
}

/// A key with the modifiers held while it is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Vec<u32>,
    pub key: u32,
}

const SHIFT: u32 = 0xffe1;
const CONTROL: u32 = 0xffe3;
// Virtualization.framework's VNC server maps Alt to Command and Meta to
// Option, as Apple's Screen Sharing does; Super does nothing. Checked
// against a macOS 15 guest: Alt_L+N opens a new TextEdit window, Meta_L+N
// types "˜".
const OPTION: u32 = 0xffe7;
const COMMAND: u32 = 0xffe9;
// An X server (the Linux desktops) reads keysyms as named.
const SUPER_L: u32 = 0xffeb;
const ALT_L: u32 = 0xffe9;

/// Which keysyms the desktop's VNC server reads as Command and Option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keymap {
    /// Virtualization.framework's server in a macOS guest.
    MacGuest,
    /// x11vnc on an X server: cmd/super is Super, alt/option is Alt.
    X11,
}

impl Keymap {
    fn command(self) -> u32 {
        match self {
            Keymap::MacGuest => COMMAND,
            Keymap::X11 => SUPER_L,
        }
    }

    fn option(self) -> u32 {
        match self {
            Keymap::MacGuest => OPTION,
            Keymap::X11 => ALT_L,
        }
    }
}

/// US-layout characters typed with Shift held, and the key that carries them.
const SHIFTED: &[(char, char)] = &[
    ('!', '1'), ('@', '2'), ('#', '3'), ('$', '4'), ('%', '5'), ('^', '6'), ('&', '7'), ('*', '8'), ('(', '9'), (')', '0'),
    ('_', '-'), ('+', '='), ('{', '['), ('}', ']'), ('|', '\\'), (':', ';'), ('"', '\''), ('<', ','), ('>', '.'), ('?', '/'), ('~', '`'),
];

/// How one character is typed. A macOS guest's server reads keys as
/// keycaps, so uppercase letters and shifted symbols hold Shift; x11vnc
/// reads the character itself and works out the modifiers (holding Shift
/// there would be undone, and `!` would arrive as `1`).
pub fn char_chord(ch: char, keymap: Keymap) -> Chord {
    match ch {
        '\n' => return Chord { modifiers: vec![], key: 0xff0d },
        '\t' => return Chord { modifiers: vec![], key: 0xff09 },
        _ => {}
    }
    let code = ch as u32;
    let keysym = |code: u32| if (0x20..0x7f).contains(&code) { code } else { 0x0100_0000 | code };
    if keymap == Keymap::X11 {
        return Chord { modifiers: vec![], key: keysym(code) };
    }
    if ch.is_ascii_uppercase() {
        return Chord { modifiers: vec![SHIFT], key: ch.to_ascii_lowercase() as u32 };
    }
    if let Some((_, base)) = SHIFTED.iter().find(|(shifted, _)| *shifted == ch) {
        return Chord { modifiers: vec![SHIFT], key: *base as u32 };
    }
    Chord { modifiers: vec![], key: keysym(code) }
}

/// A named key: `return`, `escape`, `f5`, a single character…
fn named_key(name: &str) -> Option<u32> {
    let key = match name {
        "return" | "enter" => 0xff0d,
        "tab" => 0xff09,
        "escape" | "esc" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "space" => 0x20,
        "up" => 0xff52,
        "down" => 0xff54,
        "left" => 0xff51,
        "right" => 0xff53,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        _ => {
            if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=20).contains(n)) {
                return Some(0xffbe + number - 1);
            }
            let mut chars = name.chars();
            let (Some(ch), None) = (chars.next(), chars.next()) else { return None };
            return Some(char_chord(ch.to_ascii_lowercase(), Keymap::MacGuest).key);
        }
    };
    Some(key)
}

/// Parse `cmd+shift+s`, `return`, `ctrl+c`: modifiers, then one key.
pub fn parse_chord(spec: &str, keymap: Keymap) -> Result<Chord> {
    let parts: Vec<String> = spec.split('+').map(|part| part.trim().to_ascii_lowercase()).collect();
    let Some((key, modifiers)) = parts.split_last() else { bail!("name a key, for example return or cmd+q") };
    let mut held = Vec::new();
    for modifier in modifiers {
        held.push(match modifier.as_str() {
            "cmd" | "command" | "meta" | "super" | "win" => keymap.command(),
            "shift" => SHIFT,
            "ctrl" | "control" => CONTROL,
            "alt" | "option" | "opt" => keymap.option(),
            other => bail!("unknown modifier {other:?}: use cmd, shift, ctrl or option"),
        });
    }
    let key = named_key(key).ok_or_else(|| anyhow!("unknown key {key:?}: use a character or return, tab, escape, backspace, delete, space, arrows, home, end, pageup, pagedown or f1–f20"))?;
    Ok(Chord { modifiers: held, key })
}

/// Encode an RGB frame as PNG.
pub fn png(frame: &Frame) -> Result<Vec<u8>> {
    encode_png(frame, png::Compression::Default)
}

/// Encode an RGB frame as PNG quickly, for a live view that sends many a second.
pub fn png_fast(frame: &Frame) -> Result<Vec<u8>> {
    encode_png(frame, png::Compression::Fast)
}

fn encode_png(frame: &Frame, compression: png::Compression) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, frame.width as u32, frame.height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(compression);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&frame.rgb)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_endpoint_tart_prints() {
        let endpoint = parse_endpoint("VNC server is running at vnc://:chicken-across-carry-weird@127.0.0.1:51085\n").unwrap();
        assert_eq!(endpoint, Endpoint { host: "127.0.0.1".into(), port: 51085, password: "chicken-across-carry-weird".into() });
        assert_eq!(parse_endpoint("Waiting for the VM to boot"), None);
    }

    #[test]
    fn answers_the_vnc_challenge_like_other_clients() {
        // The response a standard VNC client computes for password "password"
        // and a challenge of 0..16 (bit-reversed key bytes, DES-ECB).
        let challenge: [u8; 16] = core::array::from_fn(|i| i as u8);
        let response = vnc_auth_response("password", challenge);
        let expected: [u8; 16] = [0xb8, 0x66, 0x92, 0x41, 0x25, 0xc8, 0xee, 0xbb, 0x9d, 0xeb, 0xc1, 0xdb, 0x61, 0xc5, 0x38, 0xe2];
        assert_eq!(response, expected);
        // Only the first eight characters count, as in every VNC server.
        assert_eq!(response, vnc_auth_response("password-longer", challenge));
    }

    #[test]
    fn parses_key_chords() {
        let mac = Keymap::MacGuest;
        assert_eq!(parse_chord("cmd+q", mac).unwrap(), Chord { modifiers: vec![COMMAND], key: 'q' as u32 });
        assert_eq!(parse_chord("Ctrl+Shift+Tab", mac).unwrap(), Chord { modifiers: vec![CONTROL, SHIFT], key: 0xff09 });
        assert_eq!(parse_chord("return", mac).unwrap().key, 0xff0d);
        assert_eq!(parse_chord("f5", mac).unwrap().key, 0xffc2);
        assert!(parse_chord("hyper+q", mac).is_err());
        assert!(parse_chord("cmd+nothing", mac).is_err());
        // On an X server the modifiers are what they are called.
        assert_eq!(parse_chord("super+a", Keymap::X11).unwrap().modifiers, vec![SUPER_L]);
        assert_eq!(parse_chord("alt+f4", Keymap::X11).unwrap(), Chord { modifiers: vec![ALT_L], key: 0xffc1 });
    }

    #[test]
    fn types_shifted_characters_with_shift() {
        let mac = Keymap::MacGuest;
        assert_eq!(char_chord('A', mac), Chord { modifiers: vec![SHIFT], key: 'a' as u32 });
        assert_eq!(char_chord('?', mac), Chord { modifiers: vec![SHIFT], key: '/' as u32 });
        assert_eq!(char_chord('a', mac), Chord { modifiers: vec![], key: 'a' as u32 });
        assert_eq!(char_chord('é', mac).key, 0x0100_00e9);
        // An X server gets the character itself.
        assert_eq!(char_chord('!', Keymap::X11), Chord { modifiers: vec![], key: '!' as u32 });
        assert_eq!(char_chord('T', Keymap::X11), Chord { modifiers: vec![], key: 'T' as u32 });
        assert_eq!(char_chord('\n', Keymap::X11).key, 0xff0d);
    }

    #[test]
    fn encodes_a_frame_as_png() {
        let frame = Frame { width: 2, height: 1, rgb: vec![255, 0, 0, 0, 0, 255] };
        let bytes = png(&frame).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));
    }
}
