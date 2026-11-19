//! Whether a screenshot shows anything. A capture of a window nobody is
//! compositing (a locked screen, a sleeping display) comes out transparent or
//! one flat colour and still looks like a file; this is the measurement that
//! tells it from evidence. The native app applies it to every capture it
//! takes and the worker to every image an agent publishes.

/// Colours are counted up to here; beyond it an image is plainly not blank.
const COLOUR_CAP: usize = 4096;
/// The most any channel may vary across an image that is still one colour to
/// the eye (lossy compression and dithering move a flat fill by a step or two).
const UNIFORM_RANGE: u8 = 3;

/// What an RGBA image holds, measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub width: u32,
    pub height: u32,
    pub pixels: usize,
    pub opaque: usize,
    /// Distinct colours, counted up to a cap.
    pub colours: usize,
    /// The widest spread of any one channel across the image.
    pub range: u8,
    first: [u8; 4],
}

/// Why an image shows nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blank {
    Empty,
    Transparent,
    Flat([u8; 4]),
    /// No channel varies by more than a few steps.
    Uniform([u8; 4]),
}

impl Stats {
    pub fn measure(width: u32, height: u32, rgba: &[u8]) -> Self {
        let mut colours = std::collections::HashSet::new();
        let (mut pixels, mut opaque) = (0, 0);
        let mut first = [0; 4];
        let (mut low, mut high) = ([u8::MAX; 4], [u8::MIN; 4]);
        for pixel in rgba.chunks_exact(4) {
            let pixel = [pixel[0], pixel[1], pixel[2], pixel[3]];
            if pixels == 0 {
                first = pixel;
            }
            pixels += 1;
            if pixel[3] != 0 {
                opaque += 1;
            }
            for channel in 0..4 {
                low[channel] = low[channel].min(pixel[channel]);
                high[channel] = high[channel].max(pixel[channel]);
            }
            if colours.len() < COLOUR_CAP {
                colours.insert(pixel);
            }
        }
        let range = (0..4)
            .map(|channel| high[channel].saturating_sub(low[channel]))
            .max()
            .unwrap_or(0);
        Self {
            width,
            height,
            pixels,
            opaque,
            colours: colours.len(),
            range,
            first,
        }
    }

    /// An image nothing was drawn into: no pixels, nothing opaque, or one
    /// colour (or nearly one) from edge to edge.
    pub fn blank(&self) -> Option<Blank> {
        if self.pixels == 0 {
            Some(Blank::Empty)
        } else if self.opaque == 0 {
            Some(Blank::Transparent)
        } else if self.colours <= 1 {
            Some(Blank::Flat(self.first))
        } else if self.range <= UNIFORM_RANGE {
            Some(Blank::Uniform(self.first))
        } else {
            None
        }
    }
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}x{}, {:.1}% opaque, {}{} colours",
            self.width,
            self.height,
            self.opaque as f64 * 100. / self.pixels.max(1) as f64,
            self.colours,
            if self.colours >= COLOUR_CAP { "+" } else { "" }
        )
    }
}

impl std::fmt::Display for Blank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hex = |[r, g, b, a]: &[u8; 4]| format!("#{r:02x}{g:02x}{b:02x}{a:02x}");
        match self {
            Blank::Empty => write!(f, "the image has no pixels"),
            Blank::Transparent => write!(f, "every pixel is transparent"),
            Blank::Flat(colour) => write!(f, "every pixel is the same colour ({})", hex(colour)),
            Blank::Uniform(colour) => {
                write!(f, "every pixel is almost the same colour (near {})", hex(colour))
            }
        }
    }
}

/// Measure an encoded image (PNG or JPEG). `None` when the format is not one
/// this can read: such an image is not measured, which is not a verdict.
pub fn measure_encoded(bytes: &[u8]) -> Option<Result<Stats, String>> {
    let format = match image::guess_format(bytes) {
        Ok(format @ (image::ImageFormat::Png | image::ImageFormat::Jpeg)) => format,
        _ => return None,
    };
    Some(
        image::load_from_memory_with_format(bytes, format)
            .map(|decoded| {
                let rgba = decoded.into_rgba8();
                Stats::measure(rgba.width(), rgba.height(), rgba.as_raw())
            })
            .map_err(|error| format!("the image could not be decoded: {error}")),
    )
}

/// Why an encoded image is not evidence, with what to do instead; `None`
/// when it shows something or is in a format this cannot read.
pub fn refusal(bytes: &[u8]) -> Option<String> {
    let blank = match measure_encoded(bytes)? {
        Ok(stats) => stats.blank()?.to_string(),
        Err(error) => error,
    };
    Some(format!(
        "it is blank ({blank}). A blank image is what grabbing a screen that is locked, asleep or absent produces; it is not evidence. Render the view off-screen with the project's capture command (or build one for its UI stack), check the result, and publish that."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(pixel(x, y)));
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn a_transparent_image_is_blank() {
        let stats = Stats::measure(2, 2, &[0; 16]);
        assert_eq!(stats.blank(), Some(Blank::Transparent));
        assert_eq!(stats.blank().unwrap().to_string(), "every pixel is transparent");
    }

    #[test]
    fn one_flat_colour_is_blank_and_names_the_colour() {
        let stats = Stats::measure(2, 2, &[255u8; 16]);
        assert_eq!(stats.blank(), Some(Blank::Flat([255; 4])));
        assert_eq!(
            stats.blank().unwrap().to_string(),
            "every pixel is the same colour (#ffffffff)"
        );
    }

    #[test]
    fn an_image_with_no_pixels_is_blank() {
        assert_eq!(Stats::measure(0, 0, &[]).blank(), Some(Blank::Empty));
    }

    #[test]
    fn a_fill_that_varies_by_a_step_is_still_blank() {
        let stats = Stats::measure(2, 1, &[254, 255, 253, 255, 255, 255, 255, 255]);
        assert_eq!(stats.blank(), Some(Blank::Uniform([254, 255, 253, 255])));
    }

    #[test]
    fn a_little_text_on_a_flat_ground_is_content() {
        let mut pixels = [12u8, 13, 16, 255].repeat(10_000);
        pixels[400..404].copy_from_slice(&[230, 230, 230, 255]);
        let stats = Stats::measure(100, 100, &pixels);
        assert_eq!(stats.blank(), None);
        assert_eq!(stats.to_string(), "100x100, 100.0% opaque, 2 colours");
    }

    #[test]
    fn an_encoded_screenshot_is_measured() {
        let shot = png(8, 8, |x, y| [(x * 30) as u8, (y * 30) as u8, 90, 255]);
        assert_eq!(measure_encoded(&shot).unwrap().unwrap().blank(), None);
        let clear = png(8, 8, |_, _| [0, 0, 0, 0]);
        assert_eq!(
            measure_encoded(&clear).unwrap().unwrap().blank(),
            Some(Blank::Transparent)
        );
        let white = png(8, 8, |_, _| [255, 255, 255, 255]);
        assert_eq!(
            measure_encoded(&white).unwrap().unwrap().blank(),
            Some(Blank::Flat([255; 4]))
        );
    }

    #[test]
    fn a_blank_image_is_refused_with_what_to_do_instead() {
        let clear = png(8, 8, |_, _| [0, 0, 0, 0]);
        let refused = refusal(&clear).unwrap();
        assert!(refused.starts_with("it is blank (every pixel is transparent)."), "{refused}");
        assert!(refused.contains("Render the view off-screen"), "{refused}");
        let shot = png(8, 8, |x, y| [(x * 30) as u8, (y * 30) as u8, 90, 255]);
        assert_eq!(refusal(&shot), None);
        assert_eq!(refusal(b"GIF89a...."), None);
    }

    #[test]
    fn a_format_it_cannot_read_is_not_measured() {
        assert!(measure_encoded(b"GIF89a....").is_none());
        assert!(measure_encoded(b"not an image").is_none());
    }

    #[test]
    fn a_damaged_image_says_so() {
        let mut shot = png(4, 4, |_, _| [1, 2, 3, 255]);
        shot.truncate(40);
        assert!(measure_encoded(&shot).unwrap().is_err());
    }
}
