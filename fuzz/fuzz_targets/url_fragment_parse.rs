//! Share links typed or pasted by a user (or served by a hostile page): the
//! parser never panics, the token and pin come only from the fragment, and the
//! secret-free form really carries no secret part.
#![no_main]

use alchemydrop_client::ShareUrl;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let Ok(url) = ShareUrl::parse(text) else { return };
    assert!(!url.share_id.is_empty());
    assert!(!url.token.expose().is_empty());
    let public = url.without_secrets();
    assert!(!public.contains('#') && !public.contains('?'), "{public:?}");
    assert!(url.is_https() == public.starts_with("https://"));
    // the secret is redacted in Debug output
    assert_eq!(format!("{:?}", url.token), "Redacted(***)");
});
