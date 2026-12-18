//! API keys in Windows Credential Manager, one generic credential per key
//! variable (`Freefall/OPENROUTER_API_KEY`), readable only by this Windows
//! user. They show in Control Panel > Credential Manager > Windows Credentials.

use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

use crate::settings::KeyStore;

pub struct CredKeys;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn target(key_env: &str) -> Vec<u16> {
    wide(&format!("Freefall/{key_env}"))
}

impl KeyStore for CredKeys {
    fn get(&self, key_env: &str) -> Option<String> {
        let name = target(key_env);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: CredReadW fills `cred` on success; it is read once and freed with CredFree.
        unsafe {
            CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
            if cred.is_null() {
                return None;
            }
            let c = &*cred;
            let value = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                None
            } else {
                let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                String::from_utf8(bytes.to_vec()).ok()
            };
            CredFree(cred as *const core::ffi::c_void);
            value.filter(|v| !v.is_empty())
        }
    }

    fn set(&self, key_env: &str, value: &str) -> Result<(), String> {
        let mut name = target(key_env);
        let mut user = wide("Freefall");
        let blob = value.as_bytes();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` outlives the call; Windows copies them.
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("cannot save the key in Credential Manager: {e}"))
    }

    fn delete(&self, key_env: &str) -> Result<(), String> {
        let name = target(key_env);
        // SAFETY: a NUL-terminated name that outlives the call.
        let r = unsafe { CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None) };
        match r {
            Ok(()) => Ok(()),
            // Nothing stored: already gone.
            Err(_) if self.get(key_env).is_none() => Ok(()),
            Err(e) => Err(format!("cannot remove the key from Credential Manager: {e}")),
        }
    }
}
