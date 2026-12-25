#[derive(Default, Debug, PartialEq)]
pub struct UaDevice {
    pub browser: Option<&'static str>,
    pub os: Option<&'static str>,
    pub form: Option<&'static str>,
}

pub fn parse_ua(ua: &str) -> UaDevice {
    let has = |s: &str| ua.contains(s);
    let full = has("Chrome/") || has("Firefox/") || has("Safari/") || has("Mobile");
    let (os, form) = if has("iPhone") || has("iPod") {
        (Some("iPhone"), Some("phone"))
    } else if has("iPad") {
        (Some("iPad"), Some("tablet"))
    } else if has("Android") {
        let tablet = full && !has("Mobile");
        (
            Some("Android"),
            Some(if tablet { "tablet" } else { "phone" }),
        )
    } else if has("CrOS") {
        (Some("ChromeOS"), Some("desktop"))
    } else if has("Windows") {
        (Some("Windows"), Some("desktop"))
    } else if has("Macintosh") || has("Mac OS X") {
        (Some("macOS"), Some("desktop"))
    } else if has("Linux") || has("X11") {
        (Some("Linux"), Some("desktop"))
    } else {
        (None, None)
    };
    let ios = matches!(os, Some("iPhone" | "iPad"));
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        Some("Edge")
    } else if has("OPR/") || has("OPiOS/") {
        Some("Opera")
    } else if has("SamsungBrowser/") {
        Some("Samsung Internet")
    } else if has("Firefox/") || has("FxiOS/") {
        Some("Firefox")
    } else if has("CriOS/") || has("Chrome/") || has("Chromium/") {
        Some("Chrome")
    } else if has("Safari/") || (ios && has("AppleWebKit/")) {
        Some("Safari")
    } else {
        None
    };
    UaDevice { browser, os, form }
}
