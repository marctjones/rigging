/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Live-load privacy rules the host can turn on.
//!
//! Harbor leaves these off. Compass turns them on for fingerprint resistance
//! and third-party cookie blocking.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::{DataRequest, DataResponse};

static FINGERPRINT: AtomicBool = AtomicBool::new(false);
static BLOCK_THIRD_PARTY: AtomicBool = AtomicBool::new(false);

/// Script that hides fingerprint values Compass policy is meant to hide.
pub const FINGERPRINT_SCRIPT: &str = r#"(function () {
  if (window.__compassFingerprint) { return; }
  window.__compassFingerprint = true;
  try { Date.prototype.getTimezoneOffset = function () { return 0; }; } catch (e) {}
  try {
    Object.defineProperty(Navigator.prototype, "language", { get: function () { return "en-US"; } });
    Object.defineProperty(Navigator.prototype, "languages", { get: function () { return Object.freeze(["en-US"]); } });
  } catch (e) {}
  try {
    Object.defineProperty(Screen.prototype, "width", { get: function () { return 1920; } });
    Object.defineProperty(Screen.prototype, "height", { get: function () { return 1080; } });
    Object.defineProperty(Screen.prototype, "availWidth", { get: function () { return 1920; } });
    Object.defineProperty(Screen.prototype, "availHeight", { get: function () { return 1080; } });
  } catch (e) {}
  try {
    var noisify = function (data) {
      for (var i = 0; i < data.length; i += 4) { data[i] = data[i] ^ 1; }
      return data;
    };
    var origGet = CanvasRenderingContext2D.prototype.getImageData;
    CanvasRenderingContext2D.prototype.getImageData = function () {
      var image = origGet.apply(this, arguments);
      noisify(image.data);
      return image;
    };
    var origToData = HTMLCanvasElement.prototype.toDataURL;
    HTMLCanvasElement.prototype.toDataURL = function () {
      var ctx = this.getContext("2d");
      if (ctx) {
        var image = origGet.call(ctx, 0, 0, this.width, this.height);
        noisify(image.data);
        ctx.putImageData(image, 0, 0);
      }
      return origToData.apply(this, arguments);
    };
  } catch (e) {}
})();"#;

/// Apply host privacy switches for later loads.
pub fn set_privacy_rules(fingerprint_resistance: bool, block_third_party_cookies: bool) {
    FINGERPRINT.store(fingerprint_resistance, Ordering::SeqCst);
    BLOCK_THIRD_PARTY.store(block_third_party_cookies, Ordering::SeqCst);
}

/// True when the host asked for fingerprint resistance on live loads.
pub fn fingerprint_resistance() -> bool {
    FINGERPRINT.load(Ordering::SeqCst)
}

/// True when third-party cookies should be dropped on live loads.
pub fn block_third_party_cookies() -> bool {
    BLOCK_THIRD_PARTY.load(Ordering::SeqCst)
}

fn header_value<'a>(request: &'a DataRequest, name: &str) -> Option<&'a str> {
    request.headers.iter().find_map(|(header, value)| {
        if header.eq_ignore_ascii_case(name) {
            std::str::from_utf8(value).ok()
        } else {
            None
        }
    })
}

fn host_of(url: &str) -> Option<String> {
    crate::ParsedUrl::parse(url)
        .ok()?
        .host
        .map(|host| host.to_ascii_lowercase())
}

/// True when this request is third-party to the page that started it.
pub fn is_third_party(request: &DataRequest) -> bool {
    if let Some(site) = header_value(request, "sec-fetch-site") {
        let site = site.trim().to_ascii_lowercase();
        if site == "cross-site" {
            return true;
        }
        if site == "none" || site == "same-origin" || site == "same-site" {
            return false;
        }
    }
    let Some(request_host) = request
        .parsed_url
        .host
        .as_deref()
        .map(|host| host.to_ascii_lowercase())
        .or_else(|| host_of(&request.url))
    else {
        return false;
    };
    let Some(referer) = header_value(request, "referer") else {
        return false;
    };
    host_of(referer).is_some_and(|referer_host| referer_host != request_host)
}

fn drop_named_headers(headers: &mut Vec<(String, Vec<u8>)>, name: &str) {
    headers.retain(|(header, _)| !header.eq_ignore_ascii_case(name));
}

/// Drop Cookie on a third-party request when blocking is on.
pub fn filter_request(request: &mut DataRequest) {
    if block_third_party_cookies() && is_third_party(request) {
        drop_named_headers(&mut request.headers, "cookie");
    }
}

/// Drop Set-Cookie on a third-party response when blocking is on.
pub fn filter_response(request: &DataRequest, response: &mut DataResponse) {
    if block_third_party_cookies() && is_third_party(request) {
        drop_named_headers(&mut response.headers, "set-cookie");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParsedUrl;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn request_with(url: &str, headers: Vec<(&str, &str)>) -> DataRequest {
        DataRequest {
            url: url.into(),
            parsed_url: ParsedUrl::parse(url).unwrap(),
            method: "GET".into(),
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.into(), value.as_bytes().to_vec()))
                .collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn cross_site_fetch_is_third_party() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        set_privacy_rules(false, false);
        let request = request_with(
            "https://tracker.example/pixel",
            vec![("sec-fetch-site", "cross-site"), ("cookie", "a=1")],
        );
        assert!(is_third_party(&request));
    }

    #[test]
    fn same_origin_fetch_is_first_party() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let request = request_with(
            "https://example.com/app.js",
            vec![("sec-fetch-site", "same-origin")],
        );
        assert!(!is_third_party(&request));
    }

    #[test]
    fn unix_referer_from_another_host_is_third_party() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let request = request_with(
            "http::unix//other.example/tmp/third.sock/pixel",
            vec![("referer", "http::unix//page.example/tmp/first.sock/")],
        );
        assert!(is_third_party(&request));
    }

    #[test]
    fn unix_referer_from_the_same_host_is_first_party() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let request = request_with(
            "http::unix//page.example/tmp/first.sock/show",
            vec![("referer", "http::unix//page.example/tmp/first.sock/")],
        );
        assert!(!is_third_party(&request));
    }

    #[test]
    fn blocking_strips_third_party_cookie_headers() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        set_privacy_rules(false, true);
        let mut request = request_with(
            "https://tracker.example/pixel",
            vec![("sec-fetch-site", "cross-site"), ("Cookie", "a=1")],
        );
        filter_request(&mut request);
        assert!(request
            .headers
            .iter()
            .all(|(name, _)| !name.eq_ignore_ascii_case("cookie")));
        let mut response = DataResponse {
            url: request.url.clone(),
            status: 200,
            headers: vec![("Set-Cookie".into(), b"a=1".to_vec())],
            body: Vec::new(),
            peer: crate::Peer::absent(),
        };
        filter_response(&request, &mut response);
        assert!(response
            .headers
            .iter()
            .all(|(name, _)| !name.eq_ignore_ascii_case("set-cookie")));
        set_privacy_rules(false, false);
    }
}
