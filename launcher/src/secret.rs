//! The phone PIN: saved in the Windows Credential Manager, optionally guarded
//! by Windows Hello.
//!
//! The Credential Manager encrypts it with the Windows account (DPAPI): other
//! Windows users and anyone reading the disk cannot get it, but programs
//! running as the same user can. Windows Hello (if enabled) adds a check that
//! the person at the computer is the owner before it is used.

fn target(device_id: &str) -> String {
    format!("scrcpy-launcher/phone-pin/{device_id}")
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn save(target: &str, secret: &str) -> Result<(), String> {
        let mut target_w = wide(target);
        let mut user_w = wide("phone");
        let mut comment_w = wide("Phone PIN used by scrcpy-launcher to unlock the phone");
        let mut blob: Vec<u8> = secret.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: comment_w.as_mut_ptr(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            // This computer only (not roamed to other computers)
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user_w.as_mut_ptr(),
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        blob.iter_mut().for_each(|b| *b = 0);
        if ok != 0 {
            Ok(())
        } else {
            Err(format!(
                "Could not save the PIN in the Credential Manager ({})",
                std::io::Error::last_os_error()
            ))
        }
    }

    pub fn load(target: &str) -> Option<String> {
        let target_w = wide(target);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        if unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 || cred.is_null() {
            return None;
        }
        let secret = unsafe {
            let c = &*cred;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            String::from_utf16(&units).ok()
        };
        unsafe { CredFree(cred as *const _) };
        secret
    }

    pub fn delete(target: &str) {
        let target_w = wide(target);
        unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
    }

    pub fn verify_user(hwnd: Option<isize>, message: &str) -> Result<bool, String> {
        use windows::core::{factory, HSTRING};
        use windows::Security::Credentials::UI::{
            UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
        };
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::WinRT::{IUserConsentVerifierInterop, RoInitialize, RO_INIT_MULTITHREADED};
        use windows_future::IAsyncOperation;

        let err = |e: windows::core::Error| format!("Windows Hello failed: {}", e.message());
        unsafe {
            // Fails harmlessly if already initialized on this thread
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let availability = UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|op| op.join())
            .map_err(err)?;
        if availability != UserConsentVerifierAvailability::Available {
            return Err("Windows Hello is not set up on this computer (Settings > Accounts > Sign-in options)".into());
        }
        let message = HSTRING::from(message);
        let operation: IAsyncOperation<UserConsentVerificationResult> = match hwnd {
            // Attach the prompt to our window so that it shows in front of it
            Some(hwnd) => unsafe {
                let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(err)?;
                interop
                    .RequestVerificationForWindowAsync(HWND(hwnd as *mut _), &message)
                    .map_err(err)?
            },
            None => UserConsentVerifier::RequestVerificationAsync(&message).map_err(err)?,
        };
        Ok(operation.join().map_err(err)? == UserConsentVerificationResult::Verified)
    }
}

/// Development on other platforms only: NOT secure, never shipped
#[cfg(not(windows))]
mod imp {
    fn path(target: &str) -> std::path::PathBuf {
        crate::config::data_dir()
            .join("dev-secrets")
            .join(target.replace('/', "_"))
    }

    pub fn save(target: &str, secret: &str) -> Result<(), String> {
        let p = path(target);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(p, secret).map_err(|e| e.to_string())
    }

    pub fn load(target: &str) -> Option<String> {
        std::fs::read_to_string(path(target)).ok()
    }

    pub fn delete(target: &str) {
        let _ = std::fs::remove_file(path(target));
    }

    pub fn verify_user(_hwnd: Option<isize>, _message: &str) -> Result<bool, String> {
        Ok(true)
    }
}

pub fn save_pin(device_id: &str, pin: &str) -> Result<(), String> {
    if device_id.is_empty() {
        return Err("Connect the phone once before saving its PIN".into());
    }
    imp::save(&target(device_id), pin)
}

pub fn load_pin(device_id: &str) -> Option<String> {
    if device_id.is_empty() {
        return None;
    }
    imp::load(&target(device_id)).filter(|p| !p.is_empty())
}

pub fn has_pin(device_id: &str) -> bool {
    load_pin(device_id).is_some()
}

pub fn forget_pin(device_id: &str) {
    if !device_id.is_empty() {
        imp::delete(&target(device_id));
    }
}

/// Ask Windows Hello to confirm the user. Ok(false) if they cancelled or
/// failed, Err if Windows Hello is not available.
pub fn verify_user(hwnd: Option<isize>, message: &str) -> Result<bool, String> {
    imp::verify_user(hwnd, message)
}
