//! Icons drawn from SVG: the A2UI basic catalog's set (Material Symbols,
//! see `assets/icons/a2ui/NOTICE.md`), served to GPUI through [`asset`] by
//! the application's `AssetSource`, and [`path_icon`] for an icon given as
//! SVG path data. Both take the colour of the text around them.

use gpui::{img, prelude::*, px, svg, AnyElement, Image, ImageFormat, ObjectFit};
use std::sync::Arc;

/// Where the catalog's icons live among the assets.
const PREFIX: &str = "icons/a2ui/";

const A2UI: &[(&str, &[u8])] = &[
    (
        "accountCircle",
        include_bytes!("../assets/icons/a2ui/accountCircle.svg"),
    ),
    ("add", include_bytes!("../assets/icons/a2ui/add.svg")),
    (
        "arrowBack",
        include_bytes!("../assets/icons/a2ui/arrowBack.svg"),
    ),
    (
        "arrowForward",
        include_bytes!("../assets/icons/a2ui/arrowForward.svg"),
    ),
    (
        "attachFile",
        include_bytes!("../assets/icons/a2ui/attachFile.svg"),
    ),
    (
        "calendarToday",
        include_bytes!("../assets/icons/a2ui/calendarToday.svg"),
    ),
    ("call", include_bytes!("../assets/icons/a2ui/call.svg")),
    ("camera", include_bytes!("../assets/icons/a2ui/camera.svg")),
    ("check", include_bytes!("../assets/icons/a2ui/check.svg")),
    ("close", include_bytes!("../assets/icons/a2ui/close.svg")),
    ("delete", include_bytes!("../assets/icons/a2ui/delete.svg")),
    (
        "download",
        include_bytes!("../assets/icons/a2ui/download.svg"),
    ),
    ("edit", include_bytes!("../assets/icons/a2ui/edit.svg")),
    ("event", include_bytes!("../assets/icons/a2ui/event.svg")),
    ("error", include_bytes!("../assets/icons/a2ui/error.svg")),
    (
        "fastForward",
        include_bytes!("../assets/icons/a2ui/fastForward.svg"),
    ),
    (
        "favorite",
        include_bytes!("../assets/icons/a2ui/favorite.svg"),
    ),
    (
        "favoriteOff",
        include_bytes!("../assets/icons/a2ui/favoriteOff.svg"),
    ),
    ("folder", include_bytes!("../assets/icons/a2ui/folder.svg")),
    ("help", include_bytes!("../assets/icons/a2ui/help.svg")),
    ("home", include_bytes!("../assets/icons/a2ui/home.svg")),
    ("info", include_bytes!("../assets/icons/a2ui/info.svg")),
    (
        "locationOn",
        include_bytes!("../assets/icons/a2ui/locationOn.svg"),
    ),
    ("lock", include_bytes!("../assets/icons/a2ui/lock.svg")),
    (
        "lockOpen",
        include_bytes!("../assets/icons/a2ui/lockOpen.svg"),
    ),
    ("mail", include_bytes!("../assets/icons/a2ui/mail.svg")),
    ("menu", include_bytes!("../assets/icons/a2ui/menu.svg")),
    (
        "moreVert",
        include_bytes!("../assets/icons/a2ui/moreVert.svg"),
    ),
    (
        "moreHoriz",
        include_bytes!("../assets/icons/a2ui/moreHoriz.svg"),
    ),
    (
        "notificationsOff",
        include_bytes!("../assets/icons/a2ui/notificationsOff.svg"),
    ),
    (
        "notifications",
        include_bytes!("../assets/icons/a2ui/notifications.svg"),
    ),
    ("pause", include_bytes!("../assets/icons/a2ui/pause.svg")),
    (
        "payment",
        include_bytes!("../assets/icons/a2ui/payment.svg"),
    ),
    ("person", include_bytes!("../assets/icons/a2ui/person.svg")),
    ("phone", include_bytes!("../assets/icons/a2ui/phone.svg")),
    ("photo", include_bytes!("../assets/icons/a2ui/photo.svg")),
    ("play", include_bytes!("../assets/icons/a2ui/play.svg")),
    ("print", include_bytes!("../assets/icons/a2ui/print.svg")),
    (
        "refresh",
        include_bytes!("../assets/icons/a2ui/refresh.svg"),
    ),
    ("rewind", include_bytes!("../assets/icons/a2ui/rewind.svg")),
    ("search", include_bytes!("../assets/icons/a2ui/search.svg")),
    ("send", include_bytes!("../assets/icons/a2ui/send.svg")),
    (
        "settings",
        include_bytes!("../assets/icons/a2ui/settings.svg"),
    ),
    ("share", include_bytes!("../assets/icons/a2ui/share.svg")),
    (
        "shoppingCart",
        include_bytes!("../assets/icons/a2ui/shoppingCart.svg"),
    ),
    (
        "skipNext",
        include_bytes!("../assets/icons/a2ui/skipNext.svg"),
    ),
    (
        "skipPrevious",
        include_bytes!("../assets/icons/a2ui/skipPrevious.svg"),
    ),
    ("star", include_bytes!("../assets/icons/a2ui/star.svg")),
    (
        "starHalf",
        include_bytes!("../assets/icons/a2ui/starHalf.svg"),
    ),
    (
        "starOff",
        include_bytes!("../assets/icons/a2ui/starOff.svg"),
    ),
    ("stop", include_bytes!("../assets/icons/a2ui/stop.svg")),
    ("upload", include_bytes!("../assets/icons/a2ui/upload.svg")),
    (
        "visibility",
        include_bytes!("../assets/icons/a2ui/visibility.svg"),
    ),
    (
        "visibilityOff",
        include_bytes!("../assets/icons/a2ui/visibilityOff.svg"),
    ),
    (
        "volumeDown",
        include_bytes!("../assets/icons/a2ui/volumeDown.svg"),
    ),
    (
        "volumeMute",
        include_bytes!("../assets/icons/a2ui/volumeMute.svg"),
    ),
    (
        "volumeOff",
        include_bytes!("../assets/icons/a2ui/volumeOff.svg"),
    ),
    (
        "volumeUp",
        include_bytes!("../assets/icons/a2ui/volumeUp.svg"),
    ),
    (
        "warning",
        include_bytes!("../assets/icons/a2ui/warning.svg"),
    ),
];

/// The asset path of A2UI icon `name`, when there is one.
pub fn a2ui_path(name: &str) -> Option<String> {
    A2UI.iter()
        .any(|(icon, _)| *icon == name)
        .then(|| format!("{PREFIX}{name}.svg"))
}

/// The bytes of an asset this crate provides, for an `AssetSource`.
pub fn asset(path: &str) -> Option<&'static [u8]> {
    let name = path.strip_prefix(PREFIX)?.strip_suffix(".svg")?;
    A2UI.iter()
        .find(|(icon, _)| *icon == name)
        .map(|(_, bytes)| *bytes)
}

/// The asset paths this crate provides.
pub fn assets() -> impl Iterator<Item = String> {
    A2UI.iter().map(|(name, _)| format!("{PREFIX}{name}.svg"))
}

/// An `AssetSource` with only this crate's assets, for an application
/// that has none of its own (the examples).
pub struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(asset(path).map(std::borrow::Cow::Borrowed))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<gpui::SharedString>> {
        Ok(assets()
            .filter(|asset| asset.starts_with(path))
            .map(Into::into)
            .collect())
    }
}

/// A2UI icon `name` at `size`, tinted `tint`; `None` for a name without one.
pub fn a2ui(name: &str, size: f32, tint: u32) -> Option<AnyElement> {
    let path = a2ui_path(name)?;
    Some(
        svg()
            .path(path)
            .flex_none()
            .size(px(size))
            .text_color(crate::theme::color(tint))
            .into_any_element(),
    )
}

/// An SVG document drawing `path` (path data on a 24×24 grid, Material's
/// convention) filled with `fill`.
pub fn path_document(path: &str, fill: u32) -> String {
    let escaped = path
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" width=\"96\" height=\"96\">\
         <path fill=\"#{fill:06x}\" d=\"{escaped}\"/></svg>"
    )
}

/// An icon given as SVG path data, at `size`, filled `fill`.
pub fn path_icon(path: &str, size: f32, fill: u32) -> AnyElement {
    let image = Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        path_document(path, fill).into_bytes(),
    ));
    img(image)
        .flex_none()
        .size(px(size))
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::chat::a2ui::catalog::ICONS;

    #[test]
    fn every_catalog_icon_has_an_svg() {
        for name in ICONS {
            let path = a2ui_path(name).unwrap_or_else(|| panic!("{name} has no icon"));
            let svg = std::str::from_utf8(asset(&path).unwrap()).unwrap();
            assert!(svg.starts_with("<svg") && svg.contains("<path"), "{name}");
        }
        assert_eq!(A2UI.len(), ICONS.len());
        assert_eq!(a2ui_path("not-an-icon"), None);
        assert_eq!(asset("icons/bug.svg"), None);
    }

    #[test]
    fn path_data_cannot_break_out_of_its_attribute() {
        let doc = path_document("M0 0\"/><script/>", 0x112233);
        assert!(doc.contains("fill=\"#112233\""));
        assert!(!doc.contains("<script"));
    }
}
