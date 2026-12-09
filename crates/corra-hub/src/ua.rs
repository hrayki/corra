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

#[cfg(test)]
mod tests {
    use super::*;

    fn look(
        ua: &str,
    ) -> (
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    ) {
        let d = parse_ua(ua);
        (d.browser, d.os, d.form)
    }

    #[test]
    fn real_user_agents_name_their_browser_and_system() {
        assert_eq!(
            look(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            ),
            (Some("Chrome"), Some("Linux"), Some("desktop"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1"
            ),
            (Some("Safari"), Some("iPhone"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0.6778.73 Mobile/15E148 Safari/604.1"
            ),
            (Some("Chrome"), Some("iPhone"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148"
            ),
            (Some("Safari"), Some("iPhone"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
            ),
            (Some("Chrome"), Some("Android"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Linux; Android 14; SM-X710) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            ),
            (Some("Chrome"), Some("Android"), Some("tablet"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Linux; Android 14; SAMSUNG SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/26.0 Chrome/122.0.0.0 Mobile Safari/537.36"
            ),
            (Some("Samsung Internet"), Some("Android"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15"
            ),
            (Some("Safari"), Some("macOS"), Some("desktop"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0"
            ),
            (Some("Edge"), Some("Windows"), Some("desktop"))
        );
        assert_eq!(
            look("Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0"),
            (Some("Firefox"), Some("Linux"), Some("desktop"))
        );
        assert_eq!(look("curl/8.5.0"), (None, None, None));
    }
}
