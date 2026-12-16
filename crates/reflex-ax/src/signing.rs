//! Which running copy of an app counts as its verified copy.
//!
//! A copy at the verified (registered) path always counts. A copy at another
//! path counts only when all of these hold:
//! - its code signature is valid, checked strictly
//!   (`SecStaticCodeCheckValidity` with strict validation and nested code);
//! - the verified copy's signature is valid too;
//! - both are signed by the same Team Identifier, and that identifier is not
//!   empty: an ad-hoc signed or unsigned copy never counts this way, and an
//!   app with no team keeps the exact-path rule;
//! - its bundle identifier (sealed by that signature) is the app's.
//!
//! This accepts self-updating apps that run from a versioned folder beside a
//! launcher (Squirrel installs: `/Applications/Discord.app` starts
//! `.../app-<version>/Discord.app`), and still refuses a copy anyone else
//! built or re-signed. Nothing here sends input or starts anything: it reads
//! files on disk.

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFURL};
use objc2_security::{
    kSecCSCheckNestedCode, kSecCSSigningInformation, kSecCSStrictValidate,
    kSecCodeInfoTeamIdentifier, SecCSFlags, SecCode, SecStaticCode,
};
use std::path::Path;
use std::ptr::{self, NonNull};

/// What the signature of a bundle on disk says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Signature {
    /// The signature checked valid, strictly.
    pub valid: bool,
    /// The signing Team Identifier; `None` when there is none (ad hoc,
    /// unsigned) or it could not be read.
    pub team: Option<String>,
    /// `CFBundleIdentifier` of the bundle's `Info.plist`.
    pub bundle_id: Option<String>,
}

/// The rule (see the module docs): whether a copy at `candidate` with
/// signature `cand` counts as the app `bundle_id` whose verified copy is at
/// `verified` with signature `ver`. Paths are compared as given (pass
/// canonical paths).
pub(crate) fn accepts_copy(
    bundle_id: &str,
    verified: &Path,
    ver: &Signature,
    candidate: &Path,
    cand: &Signature,
) -> bool {
    if candidate == verified {
        return true;
    }
    fn team(s: &Signature) -> Option<&str> {
        s.team.as_deref().filter(|t| !t.trim().is_empty())
    }
    ver.valid
        && cand.valid
        && team(ver).is_some()
        && team(ver) == team(cand)
        && cand
            .bundle_id
            .as_deref()
            .is_some_and(|b| b.eq_ignore_ascii_case(bundle_id.trim()))
}

/// Reads the signature of the bundle at `path`. A bundle that cannot be
/// read, or whose signature is not valid, gives `valid: false`.
pub(crate) fn signature_of(path: &Path) -> Signature {
    let bundle_id = plist::Value::from_file(path.join("Contents/Info.plist"))
        .ok()
        .and_then(|v| {
            v.as_dictionary()?
                .get("CFBundleIdentifier")?
                .as_string()
                .map(str::to_owned)
        });
    let Some(url) = CFURL::from_file_path(path) else {
        return Signature::default();
    };
    let mut code: *const SecStaticCode = ptr::null();
    // SAFETY: `url` is a valid CFURL; `code` is a live local the call writes
    // a +1 reference into on success (Create rule), owned below.
    let status =
        unsafe { SecStaticCode::create_with_path(&url, SecCSFlags(0), NonNull::from(&mut code)) };
    let Some(code) = NonNull::new(code.cast_mut()).filter(|_| status == 0) else {
        return Signature {
            bundle_id,
            ..Signature::default()
        };
    };
    // SAFETY: owned +1 reference from the Create call above.
    let code: CFRetained<SecStaticCode> = unsafe { CFRetained::from_raw(code) };
    let strict = SecCSFlags(kSecCSStrictValidate | kSecCSCheckNestedCode);
    // SAFETY: `code` is a valid static code object; no requirement.
    let valid = unsafe { code.check_validity(strict, None) } == 0;
    let mut info: *const CFDictionary = ptr::null();
    // SAFETY: `info` is a live local the call writes a +1 dictionary into
    // on success (Copy rule), owned below.
    let status = unsafe {
        SecCode::copy_signing_information(
            &code,
            SecCSFlags(kSecCSSigningInformation),
            NonNull::from(&mut info),
        )
    };
    let team = NonNull::new(info.cast_mut())
        .filter(|_| status == 0)
        .and_then(|info| {
            // SAFETY: owned +1 reference from the Copy call above.
            let info: CFRetained<CFDictionary> = unsafe { CFRetained::from_raw(info) };
            // SAFETY: the signing information dictionary maps CFString keys
            // to CF objects.
            let info: &CFDictionary<CFString, objc2_core_foundation::CFType> =
                unsafe { &*(&*info as *const CFDictionary).cast() };
            // SAFETY: a static CFString constant of the Security framework.
            let key = unsafe { kSecCodeInfoTeamIdentifier };
            info.get(key)
                .and_then(|v| v.downcast_ref::<CFString>().map(|s| s.to_string()))
        });
    Signature {
        valid,
        team,
        bundle_id,
    }
}

/// Whether a copy of `bundle_id` at `candidate` counts as the app whose
/// verified copy is at `verified`, by the rule of this module. Reads both
/// signatures (no cache; cache the answer per process and path).
pub fn copy_is_accepted(bundle_id: &str, verified: &Path, candidate: &Path) -> bool {
    candidate == verified
        || accepts_copy(
            bundle_id,
            verified,
            &signature_of(verified),
            candidate,
            &signature_of(candidate),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(valid: bool, team: Option<&str>, bid: &str) -> Signature {
        Signature {
            valid,
            team: team.map(str::to_owned),
            bundle_id: Some(bid.to_owned()),
        }
    }

    #[test]
    fn another_copy_counts_only_when_validly_signed_by_the_same_team() {
        let bid = "com.example.App";
        let ver = Path::new("/Applications/App.app");
        let other = Path::new("/opt/app-1.2/App.app");
        let good = sig(true, Some("ABCDE12345"), bid);
        let cases = [
            // (verified signature, candidate path, candidate signature, accepted)
            (good.clone(), other, good.clone(), true),
            (
                good.clone(),
                other,
                sig(true, Some("ZZZZZ99999"), bid),
                false,
            ),
            (good.clone(), other, sig(true, None, bid), false),
            (good.clone(), other, sig(true, Some(""), bid), false),
            (sig(true, None, bid), other, sig(true, None, bid), false),
            (
                sig(true, Some(" "), bid),
                other,
                sig(true, Some(" "), bid),
                false,
            ),
            (
                good.clone(),
                other,
                sig(false, Some("ABCDE12345"), bid),
                false,
            ),
            (
                sig(false, Some("ABCDE12345"), bid),
                other,
                good.clone(),
                false,
            ),
            (
                good.clone(),
                other,
                sig(true, Some("ABCDE12345"), "com.evil.App"),
                false,
            ),
            (
                good.clone(),
                other,
                Signature {
                    bundle_id: None,
                    ..good.clone()
                },
                false,
            ),
            // The exact path keeps counting, signed or not.
            (Signature::default(), ver, Signature::default(), true),
        ];
        for (i, (v, path, c, want)) in cases.into_iter().enumerate() {
            assert_eq!(accepts_copy(bid, ver, &v, path, &c), want, "case {i}");
        }
    }
}
