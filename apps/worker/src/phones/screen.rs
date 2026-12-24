use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Something on the screen, and the middle of it in pixels of a screenshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Element {
    x: i64,
    y: i64,
    kind: String,
    text: String,
    id: String,
}

const MAX_TEXT: usize = 120;

/// One element a line: `540 1200  Button  "Sign in"  #login`.
pub(super) fn lines(elements: &[Element]) -> String {
    let line = |element: &Element| {
        let text: String = element.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TEXT).collect();
        let id = if element.id.is_empty() || element.id == element.text { String::new() } else { format!("  #{}", element.id) };
        format!("{} {}  {}  {text:?}{id}", element.x, element.y, element.kind)
    };
    elements.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn unescaped(text: &str) -> String {
    [("&quot;", "\""), ("&apos;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&#10;", "\n"), ("&amp;", "&")].iter().fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

/// The elements in what `uiautomator dump` writes.
pub(super) fn from_uiautomator(xml: &str) -> Vec<Element> {
    static NODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<node [^>]*>").expect("static pattern"));
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([a-z-]+)="([^"]*)""#).expect("static pattern"));
    static BOUNDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]$").expect("static pattern"));
    let element = |node: &str| {
        let get = |name: &str| ATTRIBUTE.captures_iter(node).find(|found| &found[1] == name).map(|found| unescaped(&found[2])).unwrap_or_default();
        let bounds = get("bounds");
        let sides: Vec<i64> = BOUNDS.captures(&bounds)?.iter().skip(1).filter_map(|side| side?.as_str().parse().ok()).collect();
        let [left, top, right, bottom] = sides[..] else { return None };
        let text = [get("text"), get("content-desc")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
        if right <= left || bottom <= top || (text.is_empty() && get("clickable") != "true") {
            return None;
        }
        let class = get("class");
        let id = get("resource-id");
        Some(Element {
            x: (left + right) / 2,
            y: (top + bottom) / 2,
            kind: class.rsplit('.').next().unwrap_or_default().to_owned(),
            text,
            id: id.rsplit('/').next().unwrap_or_default().to_owned(),
        })
    };
    NODE.find_iter(xml).filter_map(|node| element(node.as_str())).collect()
}

/// The elements in WebDriverAgent's source, whose places are in points.
pub(super) fn from_webdriver(source: &Value, scale: f64) -> Vec<Element> {
    fn walk(node: &Value, scale: f64, above: &str, found: &mut Vec<Element>) {
        let text = |key: &str| node[key].as_str().unwrap_or_default().trim().to_owned();
        let label = [text("label"), text("value")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
        let kind = text("type");
        let rect = |key: &str| node["rect"][key].as_f64().unwrap_or_default();
        let tappable = matches!(kind.as_str(), "Button" | "TextField" | "SecureTextField" | "TextView" | "SearchField" | "Switch" | "Slider" | "Cell" | "Link");
        let shown = node["isVisible"] == "1" || node["isVisible"] == true;
        if shown && kind != "Application" && (tappable || !label.is_empty()) && label != above && rect("width") > 0. {
            let middle = |from: &str, size: &str| ((rect(from) + rect(size) / 2.) * scale).round() as i64;
            found.push(Element { x: middle("x", "width"), y: middle("y", "height"), kind, text: label.clone(), id: text("rawIdentifier") });
        }
        let above = if label.is_empty() { above } else { &label };
        for child in node["children"].as_array().into_iter().flatten() {
            walk(child, scale, above, found);
        }
    }
    let mut found = Vec::new();
    walk(source, scale, "", &mut found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn android_elements_say_where_to_tap() {
        let xml = r#"<?xml version='1.0'?><hierarchy rotation="0"><node index="0" text="" resource-id="" class="android.widget.FrameLayout" content-desc="" clickable="false" bounds="[0,0][1080,2400]">
            <node text="Tom &amp; &quot;Jerry&quot;" resource-id="com.example:id/title" class="android.widget.TextView" content-desc="" clickable="false" bounds="[40,100][240,200]" />
            <node text="" resource-id="com.example:id/go" class="android.widget.ImageButton" content-desc="Go" clickable="true" bounds="[900,2000][1000,2100]" />
            <node text="gone" resource-id="" class="android.view.View" content-desc="" clickable="true" bounds="[0,0][0,0]" /></node></hierarchy>"#;
        assert_eq!(lines(&from_uiautomator(xml)), "140 150  TextView  \"Tom & \\\"Jerry\\\"\"  #title\n950 2050  ImageButton  \"Go\"  #go");
    }

    #[test]
    fn apple_elements_are_in_pixels_and_a_buttons_own_label_is_not_repeated() {
        let at = |x: i64, y: i64, width: i64, height: i64| json!({ "x": x, "y": y, "width": width, "height": height });
        let source = json!({ "type": "Application", "label": "Settings", "isVisible": "1", "rect": at(0, 0, 402, 874), "children": [
            { "type": "Button", "label": "General", "rawIdentifier": "general", "isVisible": "1", "rect": at(16, 380, 370, 53), "children": [
                { "type": "StaticText", "label": "General", "isVisible": "1", "rect": at(30, 392, 102, 29), "children": [] } ] },
            { "type": "TextField", "label": null, "value": null, "isVisible": "1", "rect": at(0, 100, 100, 20) },
            { "type": "Button", "label": "Hidden", "isVisible": "0", "rect": at(0, 0, 10, 10) } ] });
        assert_eq!(lines(&from_webdriver(&source, 3.)), "603 1220  Button  \"General\"  #general\n150 330  TextField  \"\"");
    }
}
