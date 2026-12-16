//! Which running copy of an app counts as its verified copy.
//!
//! A copy at the verified (registered) path always counts. Any other copy
//! counts only when it satisfies a code requirement built from the verified
//! copy:
//!
//! 1. the verified copy is checked first, strictly, against
//!    `anchor apple generic` (signed through Apple's certificate chain, so
//!    not ad hoc and not self-signed); only then is its Team Identifier
//!    read, and it must be non-empty and made of `[A-Za-z0-9.-]`, as must
//!    the bundle identifier;
//! 2. the requirement is `anchor apple generic and certificate
//!    leaf[subject.OU] = "<TEAM>" and identifier "<bundle id>"`: the team
//!    is taken from the leaf certificate Apple issued, never from a field
//!    the candidate reports about itself;
//! 3. a running process is checked as a process (`SecCodeCopyGuestWithAttributes`
//!    by pid, then `SecCodeCheckValidity` with that requirement), and its
//!    signing identifier, read from its signing information, must be the
//!    bundle identifier. A copy on disk with no process yet (before a
//!    launch) is checked by path with the same requirement; the process is
//!    to be checked again once it runs.
//!
//! This accepts self-updating apps that run from a versioned folder beside
//! a launcher (Squirrel installs: `/Applications/Discord.app` starts
//! `.../app-<version>/Discord.app`), and refuses ad-hoc, unsigned,
//! self-signed and other teams' copies. An app with no team keeps the
//! exact-path rule. Nothing here sends input or starts anything.

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL};
use objc2_security::{
    kSecCSCheckAllArchitectures, kSecCSCheckNestedCode, kSecCSSigningInformation,
    kSecCSStrictValidate, kSecCodeInfoFlags, kSecCodeInfoIdentifier, kSecCodeInfoTeamIdentifier,
    kSecGuestAttributePid, SecCSFlags, SecCode, SecCodeSignatureFlags, SecRequirement,
    SecStaticCode,
};
use std::path::Path;
use std::ptr::{self, NonNull};

/// The code requirement another copy must meet, or `None` when the team or
/// bundle identifier is empty or holds anything but `[A-Za-z0-9.-]` (so
/// nothing can be injected into the requirement language).
pub(crate) fn requirement_text(team: &str, bundle_id: &str) -> Option<String> {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    (plain(team) && plain(bundle_id)).then(|| {
        format!(
            "anchor apple generic and certificate leaf[subject.OU] = \"{team}\" and identifier \
             \"{bundle_id}\""
        )
    })
}

/// The decision, from what was checked: the exact verified path counts;
/// another copy counts only when it met the requirement and its signing
/// identifier is the bundle identifier.
pub(crate) fn accepted(
    bundle_id: &str,
    exact_path: bool,
    requirement_met: bool,
    identifier: Option<&str>,
) -> bool {
    exact_path || (requirement_met && identifier == Some(bundle_id.trim()))
}

/// Strict validation of every architecture and of nested code.
fn strict() -> SecCSFlags {
    SecCSFlags(kSecCSStrictValidate | kSecCSCheckNestedCode | kSecCSCheckAllArchitectures)
}

fn requirement(text: &str) -> Option<CFRetained<SecRequirement>> {
    let mut out: *mut SecRequirement = ptr::null_mut();
    // SAFETY: `text` is a valid CFString; `out` is a live local the call
    // writes a +1 reference into on success (Create rule), owned below.
    let status = unsafe {
        SecRequirement::create_with_string(
            &CFString::from_str(text),
            SecCSFlags(0),
            NonNull::from(&mut out),
        )
    };
    let out = NonNull::new(out).filter(|_| status == 0)?;
    // SAFETY: owned +1 reference from the Create call above.
    Some(unsafe { CFRetained::from_raw(out) })
}

fn static_code(path: &Path) -> Option<CFRetained<SecStaticCode>> {
    let url = CFURL::from_file_path(path)?;
    let mut out: *const SecStaticCode = ptr::null();
    // SAFETY: `url` is a valid CFURL; `out` is a live local the call writes
    // a +1 reference into on success (Create rule), owned below.
    let status =
        unsafe { SecStaticCode::create_with_path(&url, SecCSFlags(0), NonNull::from(&mut out)) };
    let out = NonNull::new(out.cast_mut()).filter(|_| status == 0)?;
    // SAFETY: owned +1 reference from the Create call above.
    Some(unsafe { CFRetained::from_raw(out) })
}

/// What a code object's signing information says.
#[derive(Debug, Default)]
struct SigningInfo {
    identifier: Option<String>,
    team: Option<String>,
    /// The ad-hoc flag is set, or the flags could not be read.
    adhoc: bool,
}

/// The signing information of `code` (a static or a dynamic code object).
fn signing_info(code: &SecStaticCode) -> Option<SigningInfo> {
    let mut info: *const CFDictionary = ptr::null();
    // SAFETY: `code` is valid; `info` is a live local the call writes a +1
    // dictionary into on success (Copy rule), owned below.
    let status = unsafe {
        SecCode::copy_signing_information(
            code,
            SecCSFlags(kSecCSSigningInformation),
            NonNull::from(&mut info),
        )
    };
    let info = NonNull::new(info.cast_mut()).filter(|_| status == 0)?;
    // SAFETY: owned +1 reference from the Copy call above.
    let info: CFRetained<CFDictionary> = unsafe { CFRetained::from_raw(info) };
    // SAFETY: the signing information maps CFString keys to CF objects.
    let info: &CFDictionary<CFString, CFType> = unsafe { &*(&*info as *const CFDictionary).cast() };
    let text = |key: &CFString| {
        info.get(key)
            .and_then(|v| v.downcast_ref::<CFString>().map(|s| s.to_string()))
    };
    // SAFETY (all three): static CFString constants of the Security
    // framework.
    let (id_key, team_key, flags_key) = unsafe {
        (
            kSecCodeInfoIdentifier,
            kSecCodeInfoTeamIdentifier,
            kSecCodeInfoFlags,
        )
    };
    let flags = info
        .get(flags_key)
        .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64));
    Some(SigningInfo {
        identifier: text(id_key),
        team: text(team_key),
        adhoc: flags.is_none_or(|f| f & i64::from(SecCodeSignatureFlags::Adhoc.bits()) != 0),
    })
}

/// The requirement other copies of `bundle_id` must meet, built from the
/// verified copy at `verified` once it passes `anchor apple generic`.
pub(crate) fn verified_requirement(bundle_id: &str, verified: &Path) -> Option<String> {
    let code = static_code(verified)?;
    let apple = requirement("anchor apple generic")?;
    // SAFETY: valid static code and requirement objects.
    if unsafe { code.check_validity(strict(), Some(&apple)) } != 0 {
        return None;
    }
    let info = signing_info(&code)?;
    if info.adhoc {
        return None;
    }
    requirement_text(&info.team?, bundle_id.trim())
}

/// Whether the running process `pid` meets `requirement` (see
/// [`verified_requirement`]) as a process, with `bundle_id` as its signing
/// identifier.
pub(crate) fn process_meets(pid: i32, bundle_id: &str, requirement_text: &str) -> bool {
    let Some(req) = requirement(requirement_text) else {
        return false;
    };
    let pid_number = CFNumber::new_i32(pid);
    // SAFETY: a static CFString constant of the Security framework.
    let key: &CFString = unsafe { kSecGuestAttributePid };
    let attrs = CFDictionary::<CFString, CFNumber>::from_slices(&[key], &[&*pid_number]);
    // SAFETY: erasing the key and value types of a CF dictionary.
    let attrs: &CFDictionary =
        unsafe { &*(&*attrs as *const CFDictionary<CFString, CFNumber>).cast() };
    let mut guest: *mut SecCode = ptr::null_mut();
    // SAFETY: `attrs` is a valid dictionary; `guest` is a live local the
    // call writes a +1 reference into on success (Copy rule), owned below.
    let status = unsafe {
        SecCode::copy_guest_with_attributes(
            None,
            Some(attrs),
            SecCSFlags(0),
            NonNull::from(&mut guest),
        )
    };
    let Some(guest) = NonNull::new(guest).filter(|_| status == 0) else {
        return false;
    };
    // SAFETY: owned +1 reference from the Copy call above.
    let guest: CFRetained<SecCode> = unsafe { CFRetained::from_raw(guest) };
    // The process itself, as it runs (a dynamic check takes the strict
    // flag only; nested code and architectures are static checks).
    // SAFETY: valid dynamic code and requirement objects.
    if unsafe { guest.check_validity(SecCSFlags(kSecCSStrictValidate), Some(&req)) } != 0 {
        return false;
    }
    // The code on disk that process was started from: every architecture
    // and nested code, against the same requirement.
    let mut on_disk: *const SecStaticCode = ptr::null();
    // SAFETY: `guest` is valid; `on_disk` is a live local the call writes a
    // +1 reference into on success (Copy rule), owned below.
    let status = unsafe { guest.copy_static_code(SecCSFlags(0), NonNull::from(&mut on_disk)) };
    let Some(on_disk) = NonNull::new(on_disk.cast_mut()).filter(|_| status == 0) else {
        return false;
    };
    // SAFETY: owned +1 reference from the Copy call above.
    let on_disk: CFRetained<SecStaticCode> = unsafe { CFRetained::from_raw(on_disk) };
    // SAFETY: valid static code and requirement objects.
    if unsafe { on_disk.check_validity(strict(), Some(&req)) } != 0 {
        return false;
    }
    // SAFETY: a SecCode is accepted wherever a SecStaticCode is by
    // `SecCodeCopySigningInformation`; the cast only changes the Rust type.
    let as_static: &SecStaticCode = unsafe { &*(&*guest as *const SecCode).cast() };
    let Some(info) = signing_info(as_static) else {
        return false;
    };
    accepted(bundle_id, false, !info.adhoc, info.identifier.as_deref())
}

/// Whether the copy on disk at `path` meets `requirement_text`, with
/// `bundle_id` as its signing identifier. For a copy with no process yet.
fn path_meets(path: &Path, bundle_id: &str, requirement_text: &str) -> bool {
    let (Some(code), Some(req)) = (static_code(path), requirement(requirement_text)) else {
        return false;
    };
    // SAFETY: valid static code and requirement objects.
    if unsafe { code.check_validity(strict(), Some(&req)) } != 0 {
        return false;
    }
    let Some(info) = signing_info(&code) else {
        return false;
    };
    accepted(bundle_id, false, !info.adhoc, info.identifier.as_deref())
}

/// Whether a copy of `bundle_id` on disk at `candidate` counts as the app
/// whose verified copy is at `verified`, by the rule of this module. For a
/// copy that is not running yet (before a launch): once it runs, check the
/// process with [`process_is_accepted`]. No cache.
pub fn copy_is_accepted(bundle_id: &str, verified: &Path, candidate: &Path) -> bool {
    candidate == verified
        || verified_requirement(bundle_id, verified)
            .is_some_and(|r| path_meets(candidate, bundle_id, &r))
}

/// A running process's identity: its pid and when it started. A pid reused
/// by a later process gives another identity, so a cache keyed by it never
/// carries an answer over to a different process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessIdentity {
    /// The process id.
    pub pid: i32,
    /// Start time, microseconds since the Unix epoch.
    pub started_us: u64,
}

impl ProcessIdentity {
    /// The identity of the running process `pid`, `None` when it is not
    /// running or cannot be read.
    pub fn of(pid: i32) -> Option<ProcessIdentity> {
        // SAFETY: all-zero bytes are a valid `proc_bsdinfo` (integers and
        // byte arrays).
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: `info` is a live, writable buffer of `size` bytes.
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        (n == size).then(|| ProcessIdentity {
            pid,
            started_us: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
        })
    }
}

/// Whether the running process `process` counts as the app `bundle_id`
/// whose verified copy is at `verified`: it runs from that path
/// (`running_from`, canonical, when known), or it meets, as a process, the
/// requirement built from the verified copy (see the module docs). False
/// when the process is gone or its pid now names another process, checked
/// before and after. No cache: key one on `process`.
pub fn process_is_accepted(
    bundle_id: &str,
    verified: &Path,
    process: ProcessIdentity,
    running_from: Option<&Path>,
) -> bool {
    if ProcessIdentity::of(process.pid) != Some(process) {
        return false;
    }
    let ok = running_from == Some(verified)
        || verified_requirement(bundle_id, verified)
            .is_some_and(|r| process_meets(process.pid, bundle_id, &r));
    ok && ProcessIdentity::of(process.pid) == Some(process)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirement_text_is_built_only_from_plain_identifiers() {
        assert_eq!(
            requirement_text("53Q6R32WPB", "com.hnc.Discord").as_deref(),
            Some(
                "anchor apple generic and certificate leaf[subject.OU] = \"53Q6R32WPB\" and \
                 identifier \"com.hnc.Discord\""
            )
        );
        assert!(requirement_text("ABC-123", "org.example.my-app").is_some());
        for (team, bid) in [
            ("", "com.a.b"),
            ("ABC", ""),
            ("ABC\" or anchor trusted", "com.a.b"),
            ("ABC", "com.a.b\" or true"),
            ("A B", "com.a.b"),
            ("ABC", "com/a"),
            ("ABC", "com.a.b\n"),
            ("ÄBC", "com.a.b"),
        ] {
            assert_eq!(requirement_text(team, bid), None, "{team:?} {bid:?}");
        }
    }

    #[test]
    fn the_decision_needs_the_requirement_and_the_identifier() {
        let bid = "com.example.App";
        // (exact path, requirement met, signing identifier, accepted)
        let cases = [
            (true, false, None, true),
            (false, true, Some(bid), true),
            (false, true, Some("com.evil.App"), false),
            (false, true, None, false),
            (false, false, Some(bid), false),
            (false, false, None, false),
        ];
        for (exact, met, id, want) in cases {
            assert_eq!(accepted(bid, exact, met, id), want, "{exact} {met} {id:?}");
        }
    }
}
