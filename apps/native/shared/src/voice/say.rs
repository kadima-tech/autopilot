//! The system voices `say -v '?'` lists, and which one reads replies.

/// One installed voice: `Ava (Premium)   en_US    # Hello! …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SayVoice {
    /// The name `say -v` takes, quality suffix included.
    pub name: String,
    pub locale: String,
}

impl SayVoice {
    fn quality(&self) -> u8 {
        if self.name.ends_with("(Premium)") {
            2
        } else if self.name.ends_with("(Enhanced)") {
            1
        } else {
            0
        }
    }

    pub fn is_english(&self) -> bool {
        self.locale.starts_with("en")
    }
}

pub fn parse_voices(listing: &str) -> Vec<SayVoice> {
    listing
        .lines()
        .filter_map(|line| {
            let described = line.split('#').next()?.trim_end();
            let (name, locale) = described.rsplit_once(char::is_whitespace)?;
            let name = name.trim();
            (!name.is_empty()).then(|| SayVoice {
                name: name.to_owned(),
                locale: locale.to_owned(),
            })
        })
        .collect()
}

/// The best installed English voice: Premium, then Enhanced, US English
/// first. `None` leaves the choice to the system voice, which is better than
/// any compact voice picked by name.
pub fn best_voice(voices: &[SayVoice]) -> Option<&SayVoice> {
    voices
        .iter()
        .filter(|voice| voice.is_english() && voice.quality() > 0)
        .max_by_key(|voice| (voice.quality(), voice.locale == "en_US"))
}

/// The voice to pass to `say`: the user's choice while it is still installed,
/// otherwise the best one.
pub fn chosen_voice<'a>(voices: &'a [SayVoice], choice: Option<&str>) -> Option<&'a str> {
    choice
        .and_then(|name| voices.iter().find(|voice| voice.name == name))
        .or_else(|| best_voice(voices))
        .map(|voice| voice.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "\
Albert              en_US    # Hello! My name is Albert.
Aman (English (India)) en_IN    # Hello! My name is Aman.
Anna                de_DE    # Hallo! Ich heiße Anna.
Anna (Premium)      de_DE    # Hallo! Ich heiße Anna.
Bad News            en_US    # Hello! My name is Bad News.
Daniel (Enhanced)   en_GB    # Hello! My name is Daniel.
Zoe (Enhanced)      en_US    # Hello! My name is Zoe.
";

    #[test]
    fn names_keep_their_spaces_and_brackets() {
        let voices = parse_voices(LISTING);
        assert_eq!(voices.len(), 7);
        assert_eq!(voices[1].name, "Aman (English (India))");
        assert_eq!(voices[1].locale, "en_IN");
        assert_eq!(voices[4].name, "Bad News");
        assert!(parse_voices("\n  \n").is_empty());
    }

    #[test]
    fn the_best_voice_is_english_and_the_highest_quality_installed() {
        let mut voices = parse_voices(LISTING);
        assert_eq!(best_voice(&voices).unwrap().name, "Zoe (Enhanced)");
        voices.extend(parse_voices("Serena (Premium)    en_GB    # Hello!"));
        assert_eq!(best_voice(&voices).unwrap().name, "Serena (Premium)");
    }

    #[test]
    fn with_only_compact_voices_the_system_voice_is_left_alone() {
        let voices = parse_voices("Albert en_US # Hi\nAnna (Premium) de_DE # Hallo");
        assert_eq!(best_voice(&voices), None);
        assert_eq!(chosen_voice(&voices, None), None);
    }

    #[test]
    fn a_chosen_voice_is_used_while_it_is_installed() {
        let voices = parse_voices(LISTING);
        assert_eq!(chosen_voice(&voices, Some("Albert")), Some("Albert"));
        assert_eq!(
            chosen_voice(&voices, Some("Removed Voice")),
            Some("Zoe (Enhanced)")
        );
    }
}
