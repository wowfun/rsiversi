//! Coarse display fields only. Upgrade admission does not depend on the user agent.
use rsi_api_device_api::BrowserDescription;

pub(super) fn describe(headers: &http::HeaderMap) -> BrowserDescription {
    let Some(value) = headers
        .get(http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
    else {
        return BrowserDescription::default();
    };
    let (platform, form_factor) = if value.contains("Android") {
        let device = if value.contains("Mobile") {
            "phone"
        } else {
            "tablet"
        };
        (Some("Android"), Some(device))
    } else if value.contains("iPhone") {
        (Some("iOS"), Some("phone"))
    } else if value.contains("iPad") {
        (Some("iPadOS"), Some("tablet"))
    } else if value.contains("Windows NT") {
        (Some("Windows"), Some("desktop"))
    } else if value.contains("Macintosh") {
        (Some("macOS"), Some("desktop"))
    } else if value.contains("CrOS") {
        (Some("ChromeOS"), Some("desktop"))
    } else if value.contains("Linux") {
        (Some("Linux"), Some("desktop"))
    } else {
        (None, None)
    };
    // Edge and Opera also include Chrome, and Chrome includes Safari.
    let browser = [
        ("Edg/", "Edge"),
        ("EdgA/", "Edge"),
        ("EdgiOS/", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chromium/", "Chromium"),
        ("Chrome/", "Chrome"),
    ]
    .into_iter()
    .find_map(|(prefix, name)| value.split_once(prefix).map(|(_, v)| (name, v)))
    .or_else(|| {
        value
            .contains("Safari/")
            .then(|| value.split_once("Version/"))?
            .map(|(_, v)| ("Safari", v))
    });
    let (name, major) = browser.map_or((None, None), |(name, version)| {
        let major = version
            .split(['.', ' '])
            .next()
            .and_then(|s| s.parse().ok());
        (Some(name), major)
    });
    BrowserDescription {
        name,
        major,
        platform,
        form_factor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(value: &str) -> BrowserDescription {
        let mut headers = http::HeaderMap::new();
        headers.insert(http::header::USER_AGENT, value.parse().unwrap());
        describe(&headers)
    }

    #[test]
    fn brand_and_major_come_from_the_same_product_and_platform_is_coarse() {
        let edge = read("Mozilla/5.0 (Windows NT 10.0) Chrome/99.0 Safari/537.36 Edg/134.0.1");
        assert_eq!((edge.name, edge.major), (Some("Edge"), Some(134)));
        assert_eq!(
            (edge.platform, edge.form_factor),
            (Some("Windows"), Some("desktop"))
        );
        let phone = read("Mozilla/5.0 (Linux; Android 12; Example) Chrome/113.0 Mobile Safari/537");
        assert_eq!(
            (phone.platform, phone.form_factor),
            (Some("Android"), Some("phone"))
        );
        let tablet = read("Mozilla/5.0 (iPad) Version/18.1 Mobile/15 Safari/604.1");
        assert_eq!(
            (tablet.name, tablet.major, tablet.form_factor),
            (Some("Safari"), Some(18), Some("tablet"))
        );
    }

    #[test]
    fn missing_and_unrecognized_values_do_not_supply_display_text() {
        assert!(describe(&http::HeaderMap::new()).name.is_none());
        let unknown = read("Unrecognized/2.3");
        assert_eq!(
            (
                unknown.name,
                unknown.major,
                unknown.platform,
                unknown.form_factor
            ),
            (None, None, None, None)
        );
        let reduced = read("Firefox/unknown Chrome/88.2");
        assert_eq!((reduced.name, reduced.major), (Some("Firefox"), None));
    }
}
