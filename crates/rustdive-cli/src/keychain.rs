//! API keys in the macOS Keychain, never in the config file.
//!
//! Why the Keychain and not the file: `config.json` is read by every command,
//! backed up by every sync, and one `cat` away from a terminal scrollback. The
//! Keychain is the one store macOS gives us that is encrypted at rest, tied to
//! the user's login, and asks before an unfamiliar binary reads it. A key that
//! lives in the file has already leaked; a key that lives in the Keychain has
//! not.
//!
//! macOS calls go directly through the Security framework. No helper process is
//! started, so a key never appears in process arguments, shell history or a
//! helper's stdout. Returned password buffers and item references are released
//! with the functions required by the Security framework.
//!
//! One item per role and provider: the account name is `<role>:<provider>`
//! (`llm:openai`, `planner:anthropic`), the service is always `rustdive`. A
//! role without an explicit provider (local Ollama, llama.cpp) stores under
//! the provider name `default`. A role that falls back to another role reads
//! the fallback's item, because the resolve functions hand over the
//! already-resolved model.

/// The Keychain service name every RustDive item lives under.
const SERVICE: &str = "rustdive";

/// The provider name used when a role names none: local endpoints share one
/// item under `default`.
pub const DEFAULT_PROVIDER: &str = "default";

/// The account name for one role and provider: `llm:openai`, `vision:default`.
///
/// Role and provider are validated by the caller against fixed allowlists
/// before they reach this function; the account name is built here so the
/// shape lives in exactly one place. An empty provider normalises to
/// `default`, so a key stored for a local endpoint is found regardless of
/// which local server answers.
fn account(role: &str, provider: &str) -> String {
    let p = provider.trim().to_ascii_lowercase();
    let p = if p.is_empty() { DEFAULT_PROVIDER } else { &p };
    format!("{role}:{p}")
}

/// Is the Keychain available on this system?
///
/// False off macOS. Callers treat that as "no key stored" rather than an
/// error: a local Ollama needs no key, and that must not fail there.
pub fn available() -> bool {
    platform::available()
}

/// Stores a key for one role and provider, replacing any previous one.
///
/// The key is passed as bytes directly to the Security framework. It is never
/// placed in a process argument, environment variable, log or config file.
pub fn store(role: &str, provider: &str, key: &str) -> Result<(), String> {
    if !available() {
        return Err("the macOS Keychain is not available on this system".into());
    }
    let key = key.trim();
    if key.is_empty() {
        return Err("an empty key is not stored".into());
    }
    if key.chars().any(|c| c.is_control()) {
        return Err("the key must not contain control characters".into());
    }
    // Delete first so a changed key replaces the old item instead of failing
    // with "duplicate item". Delete-then-add is unambiguous.
    let _ = delete(role, provider);
    platform::store(&account(role, provider), key)
        .map_err(|status| format!("Keychain write failed (OSStatus {status})"))
}

/// Reads the key for one role and provider. `None` when none is stored.
///
/// The key is returned in memory and is never printed, logged or written
/// anywhere else. A Keychain prompt or a user cancellation reads as `None`;
/// the caller reports that no key is stored and the user can retry.
pub fn read(role: &str, provider: &str) -> Option<String> {
    if !available() {
        return None;
    }
    platform::read(&account(role, provider))
}

/// Removes a key for one role and provider. Idempotent: a missing item is
/// not an error.
pub fn delete(role: &str, provider: &str) -> Result<(), String> {
    if !available() {
        return Ok(());
    }
    platform::delete(&account(role, provider))
        .map_err(|status| format!("Keychain delete failed (OSStatus {status})"))
}

/// Does a key exist for this role and provider, without reading it?
///
/// Only the item reference is requested; password bytes never move through
/// memory. The reference is released before this function returns.
pub fn exists(role: &str, provider: &str) -> bool {
    available() && platform::exists(&account(role, provider))
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_char, c_void};
    use std::ptr;

    use super::SERVICE;

    type OSStatus = i32;
    type CFTypeRef = *const c_void;
    type SecKeychainRef = *mut c_void;
    type SecKeychainItemRef = *mut c_void;

    const ERR_SEC_SUCCESS: OSStatus = 0;
    const ERR_SEC_PARAM: OSStatus = -50;
    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainAddGenericPassword(
            keychain: SecKeychainRef,
            service_name_length: u32,
            service_name: *const c_char,
            account_name_length: u32,
            account_name: *const c_char,
            password_length: u32,
            password_data: *const c_void,
            item_ref: *mut SecKeychainItemRef,
        ) -> OSStatus;
        fn SecKeychainFindGenericPassword(
            keychain_or_array: CFTypeRef,
            service_name_length: u32,
            service_name: *const c_char,
            account_name_length: u32,
            account_name: *const c_char,
            password_length: *mut u32,
            password_data: *mut *mut c_void,
            item_ref: *mut SecKeychainItemRef,
        ) -> OSStatus;
        fn SecKeychainItemDelete(item_ref: SecKeychainItemRef) -> OSStatus;
        fn SecKeychainItemFreeContent(attr_list: *mut c_void, data: *mut c_void) -> OSStatus;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// A retained keychain item reference.
    struct Item(SecKeychainItemRef);

    impl Drop for Item {
        fn drop(&mut self) {
            // SAFETY: `Item` is constructed only from a successful find, which
            // returns a retained reference. It is released exactly once here.
            unsafe { CFRelease(self.0) }
        }
    }

    /// Password bytes returned by `SecKeychainFindGenericPassword`.
    struct PasswordData(*mut c_void);

    impl Drop for PasswordData {
        fn drop(&mut self) {
            // SAFETY: the buffer came from `SecKeychainFindGenericPassword` and
            // is released with its matching content-free function exactly once.
            unsafe {
                SecKeychainItemFreeContent(ptr::null_mut(), self.0);
            }
        }
    }

    fn length(bytes: &[u8]) -> Result<u32, OSStatus> {
        u32::try_from(bytes.len()).map_err(|_| ERR_SEC_PARAM)
    }

    fn find_item(account: &str) -> Result<Item, OSStatus> {
        let service_length = length(SERVICE.as_bytes())?;
        let account_length = length(account.as_bytes())?;
        let mut item = ptr::null_mut();
        // SAFETY: all strings remain alive for the call, their lengths are in
        // bytes, optional outputs are null, and `item` is a valid out-pointer.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null(),
                service_length,
                SERVICE.as_ptr().cast(),
                account_length,
                account.as_ptr().cast(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut item,
            )
        };
        if status != ERR_SEC_SUCCESS {
            return Err(status);
        }
        if item.is_null() {
            return Err(ERR_SEC_ITEM_NOT_FOUND);
        }
        Ok(Item(item))
    }

    pub fn available() -> bool {
        true
    }

    pub fn store(account: &str, key: &str) -> Result<(), OSStatus> {
        let service_length = length(SERVICE.as_bytes())?;
        let account_length = length(account.as_bytes())?;
        let password_length = length(key.as_bytes())?;
        // SAFETY: the service, account and password buffers remain alive for
        // the call and their byte lengths match. No item reference is wanted.
        let status = unsafe {
            SecKeychainAddGenericPassword(
                ptr::null_mut(),
                service_length,
                SERVICE.as_ptr().cast(),
                account_length,
                account.as_ptr().cast(),
                password_length,
                key.as_ptr().cast(),
                ptr::null_mut(),
            )
        };
        if status == ERR_SEC_SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn read(account: &str) -> Option<String> {
        let service_length = length(SERVICE.as_bytes()).ok()?;
        let account_length = length(account.as_bytes()).ok()?;
        let mut password_length = 0u32;
        let mut password_data = ptr::null_mut();
        // SAFETY: all input strings remain alive for the call, optional item
        // output is null, and both password outputs are valid out-pointers.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null(),
                service_length,
                SERVICE.as_ptr().cast(),
                account_length,
                account.as_ptr().cast(),
                &mut password_length,
                &mut password_data,
                ptr::null_mut(),
            )
        };
        if status != ERR_SEC_SUCCESS || password_data.is_null() {
            return None;
        }
        let data = PasswordData(password_data);
        // SAFETY: the framework returned a buffer of `password_length` bytes.
        // `data` keeps it alive until after the copy into the Rust string.
        let bytes =
            unsafe { std::slice::from_raw_parts(data.0.cast::<u8>(), password_length as usize) };
        let key = String::from_utf8_lossy(bytes).trim().to_string();
        if key.is_empty() { None } else { Some(key) }
    }

    pub fn delete(account: &str) -> Result<(), OSStatus> {
        let item = match find_item(account) {
            Ok(item) => item,
            Err(ERR_SEC_ITEM_NOT_FOUND) => return Ok(()),
            Err(status) => return Err(status),
        };
        // SAFETY: `item` is a live reference from `find_item`. It remains
        // alive until after deletion and is then released by `Drop`.
        let status = unsafe { SecKeychainItemDelete(item.0) };
        if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn exists(account: &str) -> bool {
        find_item(account).is_ok()
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    pub fn available() -> bool {
        false
    }

    pub fn store(_account: &str, _key: &str) -> Result<(), i32> {
        Err(-1)
    }

    pub fn read(_account: &str) -> Option<String> {
        None
    }

    pub fn delete(_account: &str) -> Result<(), i32> {
        Ok(())
    }

    pub fn exists(_account: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_names_are_role_and_provider() {
        assert_eq!(account("llm", "openai"), "llm:openai");
        assert_eq!(account("planner", "anthropic"), "planner:anthropic");
        // Provider case does not matter: the account name normalises it.
        assert_eq!(account("llm", "OpenAI"), "llm:openai");
        // An empty provider is the shared local slot.
        assert_eq!(account("llm", ""), "llm:default");
        assert_eq!(account("llm", "   "), "llm:default");
    }

    #[test]
    fn an_empty_key_is_refused() {
        if available() {
            assert!(store("llm", "openai", "").is_err());
            assert!(store("llm", "openai", "   ").is_err());
        }
    }

    #[test]
    fn a_key_with_control_characters_is_refused() {
        if available() {
            assert!(store("llm", "openai", "sk-abc\u{0}def").is_err());
            assert!(store("llm", "openai", "sk-abc\ndef").is_err());
        }
    }

    #[test]
    fn a_missing_key_reads_as_none() {
        // A role:provider pair that was never stored. The account name is
        // deliberately absurd so a real user key can never collide with it.
        assert_eq!(read("no-such-role-xyz", "no-such-provider-xyz"), None);
        assert!(!exists("no-such-role-xyz", "no-such-provider-xyz"));
    }

    #[test]
    fn store_read_delete_round_trip_with_a_dummy_key() {
        // Only runs where the Keychain exists. Uses a throwaway account name
        // and a dummy value — never a real key.
        if !available() {
            return;
        }
        let role = "rustdive-test-dummy";
        let provider = "dummy";
        let dummy = "sk-dummy-0123456789abcdef";
        store(role, provider, dummy).expect("store dummy");
        assert_eq!(read(role, provider).as_deref(), Some(dummy));
        assert!(exists(role, provider));
        // Replacing works: store deletes first.
        store(role, provider, "sk-dummy-replaced").expect("replace dummy");
        assert_eq!(read(role, provider).as_deref(), Some("sk-dummy-replaced"));
        delete(role, provider).expect("delete dummy");
        assert_eq!(read(role, provider), None);
        assert!(!exists(role, provider));
        // Deleting again is not an error.
        delete(role, provider).expect("delete is idempotent");
    }
}
