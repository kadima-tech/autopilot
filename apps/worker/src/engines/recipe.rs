use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest as _, Sha256};

use crate::download::hex;

/// How long the harnesses in an image stay as they are.
const FRESH: u64 = 14 * 24 * 3600;

/// The name of an image that this computer makes. Another recipe has another name, and so has the same recipe some weeks later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Baked {
    name: String,
    /// The part that stays the same as time passes.
    recipe: String,
}

impl Baked {
    pub fn now(prefix: &str, recipe: &[&str]) -> Baked {
        Baked::at(prefix, recipe, SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs())
    }

    fn at(prefix: &str, recipe: &[&str], now: u64) -> Baked {
        let digest = recipe.iter().fold(Sha256::new(), |digest, part| digest.chain_update(part).chain_update([0u8])).finalize();
        let recipe = format!("{prefix}{}-", hex(&digest[..6]));
        Baked { name: format!("{recipe}{}", now / FRESH), recipe }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether this is an older one of the same recipe.
    pub fn supersedes(&self, name: &str) -> bool {
        name != self.name && name.starts_with(&self.recipe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_made_again_when_its_recipe_changes_or_it_gets_old() {
        let at = |image, now| Baked::at("autopilot-image-", &[image, "npm install"], now);
        let (base, xcode) = (at("base", 0), at("xcode", 0));
        assert_ne!(base, xcode);
        assert_eq!(at("base", FRESH - 1), base);
        let later = at("base", FRESH);
        assert!(later.supersedes(base.name()) && !later.supersedes(later.name()) && !later.supersedes(xcode.name()));
        assert!(!later.supersedes("autopilot-device-aaaaaaaa-made_1") && !later.supersedes("ghcr.io/cirruslabs/macos-tahoe-base:latest"));
    }
}
