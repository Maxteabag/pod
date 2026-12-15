use super::*;

mod storage;
mod wire;

const PROMPT: &str = "ECIT-PAYROLL-SECRET-99421";
const REPLY: &str = "CONFIDENTIAL-REPLY-77103";
const ARTIFACT: &[u8] = b"\x89PNG\r\n\x1a\n\0\xfePod-private-payroll-artifact-552808\xff";
const ADMIN: &str = "privacy-fixture-administrator-29080";

fn assert_absent(bytes: &[u8], markers: &[&[u8]]) {
    for marker in markers {
        assert!(
            !bytes.windows(marker.len()).any(|window| window == *marker),
            "found a plaintext marker on the untrusted side"
        );
    }
}
